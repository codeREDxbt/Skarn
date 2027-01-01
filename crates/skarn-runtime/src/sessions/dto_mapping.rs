//! Protocol DTO mapping helpers for agent modes, approvals, plans, todos, subagents, and traces.

use super::*;

pub(super) fn manifest_for(mode: AgentModeDto) -> Vec<ToolSpec> {
    match mode {
        AgentModeDto::Review | AgentModeDto::Auto | AgentModeDto::Autopilot => {
            skarn_ai::tool_manifest()
        }
        AgentModeDto::ReadOnly => skarn_ai::tool_manifest()
            .into_iter()
            .filter(|spec| EXPLORE_TOOLS.contains(&spec.name.as_str()))
            .collect(),
    }
}

pub(super) fn estimate_system_and_tools_breakdown(
    mode: AgentModeDto,
    rules_chars: usize,
) -> (u64, u64) {
    let manifest_chars: usize = manifest_for(mode)
        .iter()
        .map(|spec| {
            spec.name.len() + spec.description.len() + spec.parameters.to_string().len() + 24
        })
        .sum();
    let base_prompt_chars = 1_600usize;
    let system_and_rules_tokens = ((base_prompt_chars + rules_chars) / 4) as u64;
    let tools_tokens = (manifest_chars / 4) as u64;
    (system_and_rules_tokens, tools_tokens)
}

pub(super) fn map_state(state: &AgentTurnState) -> (AgentPhase, Option<String>) {
    match state {
        AgentTurnState::Thinking => (AgentPhase::Thinking, None),
        AgentTurnState::RunningTool(name) => (AgentPhase::RunningTool, Some(name.clone())),
        AgentTurnState::AwaitingApproval(_) => (AgentPhase::AwaitingApproval, None),
        AgentTurnState::Done => (AgentPhase::Done, None),
    }
}

/// The `ApprovalNeeded` card body for one router card: the target line the
/// generic card's header shows, an optional diff, and — for `run_workflow` —
/// the §18.1 confirmation payload the WorkflowCard renders (script, confirmed
/// command set, cost cap). A workflow card's `path_or_command` is the workflow
/// *name*; the script rides `workflow.script`, never `diff_or_input` (it is not
/// a diff and must not be counted as one).
pub(super) fn approval_body(
    card: &ApprovalCard,
) -> (String, Option<String>, Option<WorkflowApprovalDto>) {
    match card {
        ApprovalCard::Diff { path, diff } => (path.clone(), Some(diff.clone()), None),
        ApprovalCard::Delete { path } => (path.clone(), None, None),
        ApprovalCard::Command { command } => (command.clone(), None, None),
        ApprovalCard::Workflow {
            name,
            script,
            commands,
            max_cost_usd,
        } => (
            name.clone(),
            None,
            Some(WorkflowApprovalDto {
                name: name.clone(),
                script: script.clone(),
                commands: commands.clone(),
                max_cost_usd: *max_cost_usd,
            }),
        ),
        ApprovalCard::Plan { summary, steps } => (
            summary
                .clone()
                .unwrap_or_else(|| format!("plan with {} step(s)", steps.len())),
            None,
            None,
        ),
        ApprovalCard::Question(question_card) => (
            question_card
                .questions
                .first()
                .map(|question| question.question.clone())
                .unwrap_or_else(|| "question".to_owned()),
            None,
            None,
        ),
    }
}

/// The plan payload for the wire card (and the parked approval slot), when
/// the card is a plan.
pub(super) fn approval_plan(card: &ApprovalCard) -> Option<PlanApprovalDto> {
    match card {
        ApprovalCard::Plan { summary, steps } => Some(PlanApprovalDto {
            summary: summary.clone(),
            steps: steps.clone(),
        }),
        _ => None,
    }
}

/// §19.4: one question card maps onto the single decision prompt the UI
/// renders (`prompt` on the event, `decision_prompt` on the parked approval).
/// The option id is the label: that is the value the answer echoes back.
pub(super) fn approval_prompt(card: &ApprovalCard) -> Option<DecisionPromptDto> {
    let ApprovalCard::Question(question_card) = card else {
        return None;
    };
    let question = question_card.questions.first()?;
    Some(DecisionPromptDto::Question {
        header: None,
        question: question.question.clone(),
        options: question
            .options
            .iter()
            .map(|option| QuestionPromptOptionDto {
                id: option.label.clone(),
                label: option.label.clone(),
                description: (!option.description.is_empty()).then(|| option.description.clone()),
            })
            .collect(),
        allow_free_text: question.allow_free_text,
        free_text_placeholder: None,
    })
}

pub(super) fn plan_phase_dto(phase: skarn_ai::PlanPhase) -> PlanPhaseDto {
    match phase {
        skarn_ai::PlanPhase::Planning => PlanPhaseDto::Planning,
        skarn_ai::PlanPhase::Executing => PlanPhaseDto::Executing,
    }
}

pub(super) fn plan_approval_dto(plan: &skarn_ai::PlanDraft, api_key: &str) -> PlanApprovalDto {
    PlanApprovalDto {
        summary: plan
            .summary
            .as_deref()
            .map(|summary| redact(summary, api_key)),
        steps: plan
            .steps
            .iter()
            .map(|step| redact(step, api_key))
            .collect(),
    }
}

pub(super) fn todo_status_from_dto(status: TodoStatusDto) -> skarn_ai::TodoStatus {
    match status {
        TodoStatusDto::Pending => skarn_ai::TodoStatus::Pending,
        TodoStatusDto::InProgress => skarn_ai::TodoStatus::InProgress,
        TodoStatusDto::Completed => skarn_ai::TodoStatus::Completed,
        TodoStatusDto::Blocked => skarn_ai::TodoStatus::Blocked,
    }
}

pub(super) fn todo_dto(todo: &skarn_ai::TodoItem) -> TodoDto {
    TodoDto {
        id: todo.id.clone(),
        title: todo.title.clone(),
        status: match todo.status {
            skarn_ai::TodoStatus::Pending => TodoStatusDto::Pending,
            skarn_ai::TodoStatus::InProgress => TodoStatusDto::InProgress,
            skarn_ai::TodoStatus::Completed => TodoStatusDto::Completed,
            skarn_ai::TodoStatus::Blocked => TodoStatusDto::Blocked,
        },
        active_form: todo.active_form.clone(),
        updated_at: todo.updated_at,
    }
}

pub(super) fn fallback_tool_name(card: &ApprovalCard) -> String {
    match card {
        ApprovalCard::Diff { .. } => "write_file".into(),
        ApprovalCard::Delete { .. } => "delete_file".into(),
        ApprovalCard::Command { .. } => "bash".into(),
        ApprovalCard::Workflow { .. } => "run_workflow".into(),
        ApprovalCard::Plan { .. } => "exit_plan_mode".into(),
        ApprovalCard::Question(_) => "ask_user_question".into(),
    }
}

/// Map the runtime's completion onto the wire DTO (one shape for every
/// consumer; the frontend dedupes by `child_id`).
pub(super) fn subagent_completed_dto(
    completion: skarn_ai::SubagentCompletion,
) -> SubagentCompletedDto {
    let terminal_status = subagent_terminal_status_dto(completion.resolved_status());
    let steps_used = completion.steps_used;
    let max_steps = completion.max_steps;
    let elapsed_ms = completion.elapsed_ms;
    let clean_final = skarn_ai::strip_think_blocks(&completion.final_message);
    SubagentCompletedDto {
        child_id: completion.child_id,
        parent_session_id: SessionId::new(completion.parent_session)
            .expect("runtime parent sessions originate from a SessionId"),
        policy: subagent_policy_dto(completion.policy),
        ok: completion.ok,
        error: completion.error,
        final_message: clean_final,
        artifacts: completion
            .artifacts
            .into_iter()
            .map(|artifact| SubagentArtifactDto {
                kind: artifact.kind,
                path: artifact.path,
            })
            .collect(),
        terminal_status: Some(terminal_status),
        steps_used: Some(steps_used),
        max_steps: Some(max_steps),
        elapsed_ms: Some(elapsed_ms),
    }
}

fn subagent_terminal_status_dto(
    status: skarn_ai::SubagentTerminalStatus,
) -> SubagentTerminalStatus {
    match status {
        skarn_ai::SubagentTerminalStatus::Completed => SubagentTerminalStatus::Completed,
        skarn_ai::SubagentTerminalStatus::IterationCapReached => {
            SubagentTerminalStatus::IterationCapReached
        }
        skarn_ai::SubagentTerminalStatus::Failed => SubagentTerminalStatus::Failed,
        skarn_ai::SubagentTerminalStatus::Cancelled => SubagentTerminalStatus::Cancelled,
    }
}

fn subagent_policy_dto(policy: skarn_ai::SubagentPolicy) -> SubagentPolicyDto {
    match policy {
        skarn_ai::SubagentPolicy::ReadOnly => SubagentPolicyDto::ReadOnly,
        skarn_ai::SubagentPolicy::Full => SubagentPolicyDto::Full,
    }
}

/// Map one live runtime activity step onto the protocol. The API key is
/// scrubbed at this seam, like every other model-visible string.
pub(super) fn subagent_activity_dto(
    activity: skarn_ai::SubagentActivity,
    keys: &[String],
) -> Option<SubagentActivityDto> {
    let parent = SessionId::new(activity.parent_session).ok()?;
    let child_id = activity.child_id;
    Some(match activity.kind {
        skarn_ai::SubagentActivityKind::Started {
            name,
            policy,
            mission,
        } => SubagentActivityDto::Started {
            child_id,
            parent_session_id: parent,
            name: Some(redact_with_keys(&name, keys)),
            policy: subagent_policy_dto(policy),
            mission: redact_with_keys(&mission, keys),
        },
        skarn_ai::SubagentActivityKind::Delta {
            message_id,
            sequence,
            text,
        } => SubagentActivityDto::Delta {
            child_id,
            parent_session_id: parent,
            message_id: redact_with_keys(&message_id, keys),
            sequence,
            text: redact_with_keys(&text, keys),
        },
        skarn_ai::SubagentActivityKind::ToolCallStarted {
            call_id,
            tool_name,
            args_json,
        } => SubagentActivityDto::ToolCallStarted {
            child_id,
            parent_session_id: parent,
            call_id: redact_with_keys(&call_id, keys),
            tool_name: redact_with_keys(&tool_name, keys),
            args_json: redact_json_text(&args_json, keys),
        },
        skarn_ai::SubagentActivityKind::ToolResult {
            call_id,
            result_summary,
            is_err,
        } => SubagentActivityDto::ToolResult {
            child_id,
            parent_session_id: parent,
            call_id: redact_with_keys(&call_id, keys),
            result_summary: redact_with_keys(&result_summary, keys),
            is_err,
        },
        skarn_ai::SubagentActivityKind::StateChanged { state, tool_name } => {
            SubagentActivityDto::StateChanged {
                child_id,
                parent_session_id: parent,
                state: match state {
                    skarn_ai::SubagentRunState::Thinking => SubagentRunState::Thinking,
                    skarn_ai::SubagentRunState::RunningTool => SubagentRunState::RunningTool,
                    skarn_ai::SubagentRunState::AwaitingApproval => {
                        SubagentRunState::AwaitingApproval
                    }
                    skarn_ai::SubagentRunState::Done => SubagentRunState::Done,
                },
                tool_name: tool_name.map(|name| redact_with_keys(&name, keys)),
            }
        }
    })
}

pub(super) fn map_decision(
    decision: DecisionDto,
    answer: Option<String>,
) -> skarn_ai::AgentDecision {
    match decision {
        DecisionDto::Answer => skarn_ai::AgentDecision::Answer(answer.unwrap_or_default()),
        DecisionDto::Approve => skarn_ai::AgentDecision::Approve,
        DecisionDto::Deny => skarn_ai::AgentDecision::Deny,
        DecisionDto::ApproveAllThisTurn => skarn_ai::AgentDecision::ApproveAllThisTurn,
        DecisionDto::Revise => answer
            .map(skarn_ai::AgentDecision::Answer)
            .unwrap_or(skarn_ai::AgentDecision::Revise),
        DecisionDto::Stop => skarn_ai::AgentDecision::Stop,
    }
}

pub(super) fn permission_mode_from_dto(mode: AgentModeDto) -> PermissionMode {
    match mode {
        AgentModeDto::ReadOnly => PermissionMode::ReadOnly,
        AgentModeDto::Review => PermissionMode::Review,
        AgentModeDto::Auto => PermissionMode::Auto,
        AgentModeDto::Autopilot => PermissionMode::Autopilot,
    }
}

pub(super) fn pending_card_classification(
    card: &ApprovalCard,
    trusted: bool,
) -> (ActionClassDto, RiskLevelDto) {
    match card {
        ApprovalCard::Diff { .. } => (ActionClassDto::FileEdit, RiskLevelDto::Medium),
        ApprovalCard::Delete { .. } => (ActionClassDto::FileDelete, RiskLevelDto::High),
        ApprovalCard::Command { command } => {
            let class = skarn_ai::classify_bash_command(command);
            let risk = if !trusted && class.risk >= RiskLevel::High {
                RiskLevelDto::Critical
            } else {
                risk_dto(class.risk)
            };
            (action_class_dto(class.action_class), risk)
        }
        ApprovalCard::Workflow { .. } => (ActionClassDto::Workflow, RiskLevelDto::High),
        ApprovalCard::Plan { .. } => (ActionClassDto::PlanControl, RiskLevelDto::High),
        ApprovalCard::Question(_) => (ActionClassDto::Question, RiskLevelDto::Low),
    }
}

fn risk_dto(risk: RiskLevel) -> RiskLevelDto {
    match risk {
        RiskLevel::Low => RiskLevelDto::Low,
        RiskLevel::Medium => RiskLevelDto::Medium,
        RiskLevel::High => RiskLevelDto::High,
        RiskLevel::Critical => RiskLevelDto::Critical,
    }
}

fn action_class_dto(class: ActionClass) -> ActionClassDto {
    match class {
        ActionClass::ReadInspect => ActionClassDto::ReadInspect,
        ActionClass::FileEdit => ActionClassDto::FileEdit,
        ActionClass::FileDelete => ActionClassDto::FileDelete,
        ActionClass::CommandAllowlisted => ActionClassDto::CommandAllowlisted,
        ActionClass::CommandGated => ActionClassDto::CommandGated,
        ActionClass::Workflow => ActionClassDto::Workflow,
        ActionClass::PlanControl => ActionClassDto::PlanControl,
        ActionClass::Question => ActionClassDto::Question,
    }
}

pub(super) fn action_class_from_dto(class: ActionClassDto) -> ActionClass {
    match class {
        ActionClassDto::ReadInspect => ActionClass::ReadInspect,
        ActionClassDto::FileEdit => ActionClass::FileEdit,
        ActionClassDto::FileDelete => ActionClass::FileDelete,
        ActionClassDto::CommandAllowlisted => ActionClass::CommandAllowlisted,
        ActionClassDto::CommandGated => ActionClass::CommandGated,
        ActionClassDto::Workflow => ActionClass::Workflow,
        ActionClassDto::PlanControl => ActionClass::PlanControl,
        ActionClassDto::Question => ActionClass::Question,
    }
}

fn grant_decision_dto(decision: GrantDecision) -> GrantDecisionDto {
    match decision {
        GrantDecision::AllowOnce => GrantDecisionDto::AllowOnce,
        GrantDecision::AllowSession => GrantDecisionDto::AllowSession,
        GrantDecision::AllowProject => GrantDecisionDto::AllowProject,
        GrantDecision::DenyOnce => GrantDecisionDto::DenyOnce,
        GrantDecision::DenySession => GrantDecisionDto::DenySession,
        GrantDecision::DenyProject => GrantDecisionDto::DenyProject,
    }
}

pub(super) fn grant_decision_from_dto(decision: GrantDecisionDto) -> GrantDecision {
    match decision {
        GrantDecisionDto::AllowOnce => GrantDecision::AllowOnce,
        GrantDecisionDto::AllowSession => GrantDecision::AllowSession,
        GrantDecisionDto::AllowProject => GrantDecision::AllowProject,
        GrantDecisionDto::DenyOnce => GrantDecision::DenyOnce,
        GrantDecisionDto::DenySession => GrantDecision::DenySession,
        GrantDecisionDto::DenyProject => GrantDecision::DenyProject,
    }
}

pub(super) fn scoped_grant_dto(entry: &ScopedGrantEntry) -> ScopedGrantDto {
    ScopedGrantDto {
        action_class: action_class_dto(entry.action_class),
        target_pattern: entry.target_pattern.clone(),
        decision: grant_decision_dto(entry.decision),
        max_risk: risk_dto(entry.max_risk),
    }
}

fn execution_tier_dto(tier: ExecutionTier) -> ExecutionTierDto {
    match tier {
        ExecutionTier::Tier1Deterministic => ExecutionTierDto::Tier1Deterministic,
        ExecutionTier::Tier2DecisionModel => ExecutionTierDto::Tier2DecisionModel,
        ExecutionTier::Tier3GeneralLlm => ExecutionTierDto::Tier3GeneralLlm,
    }
}

fn decision_phase_dto(phase: DecisionPhase) -> DecisionPhaseDto {
    match phase {
        DecisionPhase::Snapshotted => DecisionPhaseDto::Snapshotted,
        DecisionPhase::Routed => DecisionPhaseDto::Routed,
        DecisionPhase::Inferred => DecisionPhaseDto::Inferred,
        DecisionPhase::SchemaValidated => DecisionPhaseDto::SchemaValidated,
        DecisionPhase::PolicyEvaluated => DecisionPhaseDto::PolicyEvaluated,
        DecisionPhase::ApprovalPending => DecisionPhaseDto::ApprovalPending,
        DecisionPhase::SnapshotRechecked => DecisionPhaseDto::SnapshotRechecked,
        DecisionPhase::Executed => DecisionPhaseDto::Executed,
        DecisionPhase::Verified => DecisionPhaseDto::Verified,
        DecisionPhase::Stale => DecisionPhaseDto::Stale,
        DecisionPhase::Escalated => DecisionPhaseDto::Escalated,
        DecisionPhase::Rejected => DecisionPhaseDto::Rejected,
        DecisionPhase::Cancelled => DecisionPhaseDto::Cancelled,
        DecisionPhase::Failed => DecisionPhaseDto::Failed,
    }
}

pub(super) fn decision_trace_dto(
    request_id: &RequestId,
    session_id: &SessionId,
    turn_id: &TurnId,
    trace: &skarn_ai::ToolDecisionTrace,
    keys: &[String],
) -> DecisionTraceDto {
    let expl = &trace.explanation;
    DecisionTraceDto {
        request_id: request_id.clone(),
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        call_id: redact_with_keys(&trace.call_id, keys),
        trace_id: redact_with_keys(&expl.trace_id, keys),
        action_id: redact_with_keys(&trace.action_id, keys),
        risk: risk_dto(trace.risk),
        phase: decision_phase_dto(trace.phase),
        selected_tier: execution_tier_dto(expl.selected_tier),
        candidate_tiers: expl
            .candidate_tiers
            .iter()
            .copied()
            .map(execution_tier_dto)
            .collect(),
        candidate_providers: expl
            .candidate_providers
            .iter()
            .map(|p| redact_with_keys(p, keys))
            .collect(),
        provider_id: expl
            .provider_id
            .as_deref()
            .map(|p| redact_with_keys(p, keys)),
        model_id: expl.model_id.as_deref().map(|m| redact_with_keys(m, keys)),
        hop_count: expl.hop_count,
        privacy_blocked_cloud: expl.privacy_blocked_cloud,
        reason_code: redact_with_keys(&expl.reason_code, keys),
        calibrated_threshold: expl.calibrated_threshold,
        raw_confidence: expl.raw_confidence,
        fsm_path: expl
            .fsm_path
            .iter()
            .copied()
            .map(decision_phase_dto)
            .collect(),
        candidate_probabilities: trace
            .candidate_probabilities
            .iter()
            .map(|cp| CandidateProbabilityDto {
                label: redact_with_keys(&cp.label, keys),
                probability: cp.probability,
            })
            .collect(),
        evidence_items: trace
            .evidence_items
            .iter()
            .map(|ev| DecisionEvidenceSummaryDto {
                id: redact_with_keys(&ev.id, keys),
                source_kind: format!("{:?}", ev.source_kind),
                source_ref: redact_with_keys(&ev.source_ref, keys),
                trust: format!("{:?}", ev.trust),
                summary: redact_with_keys(&ev.summary, keys),
            })
            .collect(),
        validation_errors: trace
            .validation_errors
            .iter()
            .map(|ve| DecisionValidationErrorDto {
                code: redact_with_keys(&ve.code, keys),
                field: redact_with_keys(&ve.field, keys),
                message: redact_with_keys(&ve.message, keys),
            })
            .collect(),
        estimated_cost_usd: expl.usage.map(|u| u.estimated_cost_usd),
        latency_ms: Some(expl.latency_ms),
        risk_reasons: trace
            .risk_reasons
            .iter()
            .map(|r| redact_with_keys(r, keys))
            .collect(),
    }
}

pub(super) fn rule_source_dto(source: &skarn_decision::RuleSource) -> RuleSourceDto {
    RuleSourceDto {
        path: source.path.clone(),
        scope: match source.scope {
            RuleScope::Global => RuleScopeDto::Global,
            RuleScope::Workspace => RuleScopeDto::Workspace,
        },
        active: source.active,
        inactive_reason: source.reason.clone(),
        digest: source.digest.clone(),
    }
}

pub(super) fn checkpoint_summary_dto(
    session_id: &SessionId,
    manifest: &TurnCheckpointManifest,
    undone: bool,
    conflicts: Vec<UndoConflictDto>,
) -> TurnCheckpointSummaryDto {
    TurnCheckpointSummaryDto {
        session_id: session_id.clone(),
        turn_id: TurnId::new(manifest.turn_id.clone())
            .unwrap_or_else(|_| TurnId::new("turn-unknown").expect("fallback turn id is valid")),
        created_at_ms: manifest.created_at_ms,
        files: manifest
            .files
            .iter()
            .map(|f| TurnCheckpointFileDto {
                path: f.rel_path.clone(),
                existed_before: f.existed_before,
                existed_after: f.existed_after,
            })
            .collect(),
        undone,
        conflicts,
    }
}
