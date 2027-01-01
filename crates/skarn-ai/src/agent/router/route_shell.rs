use serde_json::{Map, Value};
use skarn_decision::{ActionClass, DecisionPhase, PolicyVerdict, RiskLevel, SnapshotCapturer};

use crate::chat_types::{ToolCall, ToolResult};

use super::super::tools::bash;
use super::super::ApprovalCard;
use super::args::{opt_str, opt_u64, req_str};
use super::context::{PendingExecutionState, ToolContext};
use super::route::{build_tier1_explanation, evaluate_ctx_policy};
use super::types::{ToolDecisionTrace, ToolOutcome};

pub(super) async fn route_bash(
    ctx: &ToolContext,
    call: &ToolCall,
    args: &Map<String, Value>,
) -> Result<ToolOutcome, String> {
    let command = req_str(args, &call.name, "command")?;
    let timeout_secs = opt_u64(args, &call.name, "timeout_secs")?;
    let cwd = opt_str(args, &call.name, "cwd")?;
    let snapshot = SnapshotCapturer::capture(
        ctx.workspace_reader.as_ref(),
        &[],
        super::super::session::now_millis(),
    )
    .map_err(|d| d.to_string())?;
    if bash::is_allowlisted(&command, &ctx.settings.auto_approve_commands) {
        if let PolicyVerdict::Reject { reason_code } = evaluate_ctx_policy(
            ctx,
            &snapshot,
            ActionClass::ReadInspect,
            RiskLevel::Low,
            &command,
        ) {
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                "bash_allowlisted",
                RiskLevel::Low,
                DecisionPhase::Rejected,
                build_tier1_explanation(
                    reason_code.clone(),
                    vec![
                        DecisionPhase::Snapshotted,
                        DecisionPhase::PolicyEvaluated,
                        DecisionPhase::Rejected,
                    ],
                ),
            ));
            return Ok(ToolOutcome::Ready(ToolResult::policy_blocked(
                &call.id,
                format!("rejected by policy ({reason_code})"),
            )));
        }
        let res = bash::run_bash(ctx, &call.id, &command, timeout_secs, cwd.as_deref()).await;
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            "bash_allowlisted",
            RiskLevel::Low,
            if res.ok {
                DecisionPhase::Verified
            } else {
                DecisionPhase::Failed
            },
            build_tier1_explanation(
                "allowlisted_command_auto",
                vec![
                    DecisionPhase::Snapshotted,
                    DecisionPhase::Routed,
                    DecisionPhase::PolicyEvaluated,
                    DecisionPhase::Executed,
                    DecisionPhase::Verified,
                ],
            ),
        ));
        Ok(ToolOutcome::Ready(res))
    } else if !ctx.workspace_reader.workspace_trusted() || !ctx.settings.workspace_trusted {
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            "bash_gated",
            RiskLevel::High,
            DecisionPhase::Rejected,
            build_tier1_explanation(
                "workspace_untrusted",
                vec![
                    DecisionPhase::Snapshotted,
                    DecisionPhase::PolicyEvaluated,
                    DecisionPhase::Rejected,
                ],
            ),
        ));
        Ok(ToolOutcome::Ready(ToolResult::policy_blocked(
            &call.id,
            "workspace is untrusted; trust this workspace before running risky commands",
        )))
    } else {
        let classification = bash::classify_bash_command(&command);
        let action_id = if classification.risk == RiskLevel::Low
            && classification.action_class == ActionClass::ReadInspect
        {
            "bash_readonly"
        } else if classification.risk < RiskLevel::High {
            "bash_standard"
        } else {
            "bash_gated"
        };
        let verdict = if ctx.force_bash_approval {
            PolicyVerdict::RequireApproval {
                reason_code: "workflow_bash_always_gated".into(),
            }
        } else {
            evaluate_ctx_policy(
                ctx,
                &snapshot,
                classification.action_class,
                classification.risk,
                &command,
            )
        };
        match verdict {
            PolicyVerdict::Reject { reason_code } => {
                ctx.push_trace(ToolDecisionTrace::simple(
                    call.id.clone(),
                    action_id,
                    classification.risk,
                    DecisionPhase::Rejected,
                    build_tier1_explanation(
                        reason_code.clone(),
                        vec![
                            DecisionPhase::Snapshotted,
                            DecisionPhase::PolicyEvaluated,
                            DecisionPhase::Rejected,
                        ],
                    ),
                ));
                Ok(ToolOutcome::Ready(ToolResult::policy_blocked(
                    &call.id,
                    format!("rejected by policy ({reason_code})"),
                )))
            }
            PolicyVerdict::AutoProceed { reason_code, .. } => {
                let res =
                    bash::run_bash(ctx, &call.id, &command, timeout_secs, cwd.as_deref()).await;
                ctx.push_trace(ToolDecisionTrace::simple(
                    call.id.clone(),
                    action_id,
                    classification.risk,
                    if res.ok {
                        DecisionPhase::Verified
                    } else {
                        DecisionPhase::Failed
                    },
                    build_tier1_explanation(
                        reason_code,
                        vec![
                            DecisionPhase::Snapshotted,
                            DecisionPhase::Routed,
                            DecisionPhase::PolicyEvaluated,
                            DecisionPhase::Executed,
                            if res.ok {
                                DecisionPhase::Verified
                            } else {
                                DecisionPhase::Failed
                            },
                        ],
                    ),
                ));
                Ok(ToolOutcome::Ready(res))
            }
            PolicyVerdict::RequireApproval { reason_code }
            | PolicyVerdict::Escalate { reason_code, .. } => {
                let explanation = build_tier1_explanation(
                    reason_code,
                    vec![
                        DecisionPhase::Snapshotted,
                        DecisionPhase::Routed,
                        DecisionPhase::SchemaValidated,
                        DecisionPhase::PolicyEvaluated,
                        DecisionPhase::ApprovalPending,
                    ],
                );
                ctx.push_trace(
                    ToolDecisionTrace::simple(
                        call.id.clone(),
                        action_id,
                        classification.risk,
                        DecisionPhase::ApprovalPending,
                        explanation.clone(),
                    )
                    .with_risk_reasons(
                        classification
                            .risk_reasons
                            .iter()
                            .copied()
                            .map(str::to_owned)
                            .collect(),
                    ),
                );
                ctx.pending_executions
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(
                        call.id.clone(),
                        PendingExecutionState {
                            snapshot,
                            precondition: None,
                            action_id: action_id.to_owned(),
                            action_class: classification.action_class,
                            risk: classification.risk,
                            target: command.clone(),
                            target_paths: Vec::new(),
                            explanation,
                        },
                    );
                Ok(ToolOutcome::NeedsApproval(ApprovalCard::Command {
                    command,
                }))
            }
        }
    }
}
