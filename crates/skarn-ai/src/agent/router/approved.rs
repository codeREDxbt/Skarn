use skarn_decision::{
    ActionClass, DecisionPhase, RiskLevel, RoutingExplanation, SnapshotRechecker,
};

use crate::chat_types::{ToolCall, ToolResult};

use super::super::plan;
use super::super::tools::{bash, fs};
use super::args::{
    disabled_by_policy, opt_bool, opt_str, opt_u64, parse_arguments, parse_workflow, req_str,
};
use super::context::ToolContext;
use super::manifest::WORKFLOW_CONFIRMED;
use super::route::{
    build_tier1_explanation, is_workspace_filesystem_tool, no_project_attached_message,
    record_turn_change,
};
use super::types::{ToolDecisionTrace, WorkflowPlan};

/// Execute an **approved** side-effecting call (§17.4): 5c hands the
/// original [`ToolCall`] back after the user's Approve /
/// ApproveAllThisTurn. This is the only path that writes, deletes, or
/// runs non-allowlisted bash — and it re-runs every guard (arguments are
/// re-parsed, paths re-resolved, edits re-validated against the file as
/// it is now), so a stale approval cannot be replayed against a changed
/// workspace.
///
/// `run_workflow` is re-validated here too but **does not execute**: it
/// returns [`workflow_confirmed_result`], an acknowledgment of the user's
/// explicit confirmation. The desktop starts the engine separately through
/// `workflow_run`, validating script syntax and extracting commands against
/// the supplied grant. This path creates no journal or subagent and reports
/// neither engine startup nor run completion.
///
/// Only `write_file`/`edit_file`/`delete_file`/`bash`/`run_workflow`
/// execute (or, for the workflow, validate-and-report) here; anything
/// else is an error result (read tools already ran, and a card was never
/// built for them).
pub async fn execute_approved(ctx: &ToolContext, call: ToolCall) -> ToolResult {
    if ctx.cancel_token.is_cancelled() {
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            call.name.clone(),
            RiskLevel::High,
            DecisionPhase::Cancelled,
            build_tier1_explanation("cancelled_before_execution", vec![DecisionPhase::Cancelled]),
        ));
        return ToolResult::error(
            &call.id,
            "action cancelled: workspace trust revoked or turn stopped",
        );
    }
    if !ctx.has_workspace && is_workspace_filesystem_tool(&call.name) {
        return ToolResult::error(&call.id, no_project_attached_message(&call.name));
    }
    // §19.3: a child policy is structural on both router entry points.
    if let Some(policy) = ctx.policy {
        if !policy.allows(&call.name) {
            return ToolResult::policy_blocked(&call.id, disabled_by_policy(&call.name, policy));
        }
    }
    // Phase 9b: a stale or pre-plan approval cannot bypass plan mode. The
    // gate runs before argument parsing for the same structural reason as
    // `route`.
    if plan::is_planning(&ctx.plan) && plan::is_side_effecting_tool(&call.name) {
        return ToolResult::policy_blocked(&call.id, plan::plan_mode_rejection(&call.name));
    }
    let pending = ctx
        .pending_executions
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&call.id);
    if let Some(ref state) = pending {
        let target_refs: Vec<&str> = state.target_paths.iter().map(String::as_str).collect();
        let require_clean = !state.target_paths.is_empty();
        if let Err(drift) = SnapshotRechecker::recheck(
            &state.snapshot,
            ctx.workspace_reader.as_ref(),
            &target_refs,
            require_clean,
        ) {
            let is_trust_drift = matches!(drift, skarn_decision::DriftReason::TrustDrifted { .. });
            let phase = if is_trust_drift {
                DecisionPhase::Rejected
            } else {
                DecisionPhase::Stale
            };
            let mut path = state.explanation.fsm_path.clone();
            path.push(DecisionPhase::SnapshotRechecked);
            path.push(phase);
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                state.action_id.clone(),
                state.risk,
                phase,
                RoutingExplanation {
                    reason_code: format!("snapshot_drifted: {drift}"),
                    fsm_path: path,
                    ..state.explanation.clone()
                },
            ));
            let msg = format!("snapshot drifted before execution: {drift}");
            return if is_trust_drift {
                ToolResult::policy_blocked(&call.id, msg)
            } else {
                ToolResult::error(&call.id, msg)
            };
        }
    }
    let args = match parse_arguments(&call.name, &call.arguments) {
        Ok(args) => args,
        Err(message) => return ToolResult::error(&call.id, message),
    };
    let write_backup = ctx.checkpoint_store.is_none();
    match call.name.as_str() {
        "write_file" => {
            let path = match req_str(&args, &call.name, "path") {
                Ok(p) => p,
                Err(m) => return ToolResult::error(&call.id, m),
            };
            let content = match req_str(&args, &call.name, "content") {
                Ok(c) => c,
                Err(m) => return ToolResult::error(&call.id, m),
            };
            let cas = fs::apply_write_cas(
                &ctx.root,
                &call.id,
                &path,
                &content,
                pending.as_ref().and_then(|s| s.precondition.as_ref()),
                write_backup,
            );
            if let Some(change) = cas.file_change {
                record_turn_change(&ctx.turn_changes, change);
            }
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                "write_file",
                RiskLevel::Medium,
                if cas.tool_result.ok {
                    DecisionPhase::Verified
                } else {
                    DecisionPhase::Failed
                },
                build_tier1_explanation(
                    if cas.tool_result.ok {
                        "verified_execution"
                    } else {
                        "cas_execution_failed"
                    },
                    vec![
                        DecisionPhase::SnapshotRechecked,
                        DecisionPhase::Executed,
                        if cas.tool_result.ok {
                            DecisionPhase::Verified
                        } else {
                            DecisionPhase::Failed
                        },
                    ],
                ),
            ));
            cas.tool_result
        }
        "edit_file" => {
            let path = match req_str(&args, &call.name, "path") {
                Ok(p) => p,
                Err(m) => return ToolResult::error(&call.id, m),
            };
            let old_str = match req_str(&args, &call.name, "old_str") {
                Ok(s) => s,
                Err(m) => return ToolResult::error(&call.id, m),
            };
            let new_str = match req_str(&args, &call.name, "new_str") {
                Ok(s) => s,
                Err(m) => return ToolResult::error(&call.id, m),
            };
            let replace_all = match opt_bool(&args, &call.name, "replace_all") {
                Ok(v) => v.unwrap_or(false),
                Err(m) => return ToolResult::error(&call.id, m),
            };
            let cas = fs::apply_edit_cas(
                &ctx.root,
                &call.id,
                fs::EditRequest {
                    path: &path,
                    old_str: &old_str,
                    new_str: &new_str,
                    replace_all,
                },
                pending.as_ref().and_then(|s| s.precondition.as_ref()),
                write_backup,
            );
            if let Some(change) = cas.file_change {
                record_turn_change(&ctx.turn_changes, change);
            }
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                "edit_file",
                RiskLevel::Medium,
                if cas.tool_result.ok {
                    DecisionPhase::Verified
                } else {
                    DecisionPhase::Failed
                },
                build_tier1_explanation(
                    if cas.tool_result.ok {
                        "verified_execution"
                    } else {
                        "cas_execution_failed"
                    },
                    vec![
                        DecisionPhase::SnapshotRechecked,
                        DecisionPhase::Executed,
                        if cas.tool_result.ok {
                            DecisionPhase::Verified
                        } else {
                            DecisionPhase::Failed
                        },
                    ],
                ),
            ));
            cas.tool_result
        }
        "delete_file" => {
            let path = match req_str(&args, &call.name, "path") {
                Ok(p) => p,
                Err(m) => return ToolResult::error(&call.id, m),
            };
            let cas = fs::apply_delete_cas(
                &ctx.root,
                &call.id,
                &path,
                pending.as_ref().and_then(|s| s.precondition.as_ref()),
            );
            if let Some(change) = cas.file_change {
                record_turn_change(&ctx.turn_changes, change);
            }
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                "delete_file",
                RiskLevel::High,
                if cas.tool_result.ok {
                    DecisionPhase::Verified
                } else {
                    DecisionPhase::Failed
                },
                build_tier1_explanation(
                    if cas.tool_result.ok {
                        "verified_execution"
                    } else {
                        "cas_execution_failed"
                    },
                    vec![
                        DecisionPhase::SnapshotRechecked,
                        DecisionPhase::Executed,
                        if cas.tool_result.ok {
                            DecisionPhase::Verified
                        } else {
                            DecisionPhase::Failed
                        },
                    ],
                ),
            ));
            cas.tool_result
        }
        "bash" => {
            let command = match req_str(&args, &call.name, "command") {
                Ok(c) => c,
                Err(m) => return ToolResult::error(&call.id, m),
            };
            if (!ctx.workspace_reader.workspace_trusted() || !ctx.settings.workspace_trusted)
                && !bash::is_allowlisted(&command, &ctx.settings.auto_approve_commands)
            {
                ctx.push_trace(ToolDecisionTrace::simple(
                    call.id.clone(),
                    "bash_gated",
                    RiskLevel::High,
                    DecisionPhase::Rejected,
                    build_tier1_explanation(
                        "workspace_untrusted",
                        vec![DecisionPhase::SnapshotRechecked, DecisionPhase::Rejected],
                    ),
                ));
                return ToolResult::policy_blocked(
                    &call.id,
                    "workspace is untrusted; trust this workspace before running risky commands",
                );
            }
            let timeout_secs = match opt_u64(&args, &call.name, "timeout_secs") {
                Ok(v) => v,
                Err(m) => return ToolResult::error(&call.id, m),
            };
            let cwd = match opt_str(&args, &call.name, "cwd") {
                Ok(v) => v,
                Err(m) => return ToolResult::error(&call.id, m),
            };
            let classification = bash::classify_bash_command(&command);
            let res = bash::run_bash(ctx, &call.id, &command, timeout_secs, cwd.as_deref()).await;
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                if classification.risk == RiskLevel::Low
                    && classification.action_class == ActionClass::ReadInspect
                {
                    "bash_readonly"
                } else if classification.risk < RiskLevel::High {
                    "bash_standard"
                } else {
                    "bash_gated"
                },
                classification.risk,
                if res.ok {
                    DecisionPhase::Verified
                } else {
                    DecisionPhase::Failed
                },
                build_tier1_explanation(
                    if res.ok {
                        "verified_execution"
                    } else {
                        "command_execution_failed"
                    },
                    vec![
                        DecisionPhase::SnapshotRechecked,
                        DecisionPhase::Executed,
                        if res.ok {
                            DecisionPhase::Verified
                        } else {
                            DecisionPhase::Failed
                        },
                    ],
                ),
            ));
            res
        }
        // §18.1: re-validate the card payload and acknowledge confirmation.
        // The desktop starts the engine separately; never run a script here.
        "run_workflow" => match parse_workflow(&args, &call.name) {
            Ok(plan) => workflow_confirmed_result(&call.id, &plan),
            Err(message) => ToolResult::error(&call.id, message),
        },
        // Phase 9b: the only path that leaves plan mode. It runs after the
        // user's Approve on the plan card; the re-validation means a stale
        // card cannot smuggle a changed step list through.
        "exit_plan_mode" => match plan::parse_plan(&args) {
            Ok(draft) => {
                let mut session = plan::lock(&ctx.plan);
                if session.phase != plan::PlanPhase::Planning {
                    return ToolResult::error(
                        &call.id,
                        "the plan is no longer active: the session already left plan mode",
                    );
                }
                session.phase = plan::PlanPhase::Executing;
                session.plan = Some(draft.clone());
                plan::seed_todos_from_plan(&mut session, &draft);
                drop(session);
                plan_approved_result(&call.id, &draft)
            }
            Err(message) => ToolResult::error(&call.id, message),
        },
        other => ToolResult::error(
            &call.id,
            format!("`{other}` is not a side-effecting tool — nothing to approve"),
        ),
    }
}

/// Acknowledge the user's confirmation of the validated card payload.
///
/// `ok` means confirmation succeeded, not that a workflow started or finished.
/// The desktop handles startup separately through `workflow_run`, checking
/// script commands against the model-supplied grant; the engine rechecks it.
/// The message echoes the supplied command count and cap, not execution evidence.
pub fn workflow_confirmed_result(id: impl Into<String>, plan: &WorkflowPlan) -> ToolResult {
    ToolResult::success(
        id,
        format!(
            "run_workflow `{}`: {WORKFLOW_CONFIRMED} - confirmation acknowledged \
             ({} command(s), cap ${:.2}). This acknowledgment does not report workflow \
             startup or completion; the IDE handles execution separately. Do not call \
             run_workflow again for this script; the Workflows panel reports progress.",
            plan.name,
            plan.commands.len(),
            plan.max_cost_usd
        ),
    )
}

/// A denied card's tool result (§17.4: "a denied tool returns a
/// tool-result of `\"user denied this action\"`"). 5c calls this on
/// Deny and continues the loop.
pub fn denied_result(call: &ToolCall) -> ToolResult {
    ToolResult::error(&call.id, "user denied this action")
}

/// The tool result for an approved plan card (Phase 9b). The session is
/// now executing, but approval of the *plan* is not approval of any write:
/// every write/delete/bash still builds its own card.
pub fn plan_approved_result(id: impl Into<String>, plan: &plan::PlanDraft) -> ToolResult {
    let summary = plan
        .summary
        .as_deref()
        .map(|summary| format!(" ({summary})"))
        .unwrap_or_default();
    ToolResult::success(
        id,
        format!(
            "plan approved{summary}: {} step(s). The session is now in execution mode. \
             Write, delete, and bash tools are available again but each side effect still \
             needs its own approval card. Keep the todo list current as you work.",
            plan.steps.len()
        ),
    )
}

/// The tool result after the user chooses Revise on a plan card (Phase 9b).
/// The session stays in plan mode; the model must propose a new plan.
pub fn revise_plan_result(call: &ToolCall) -> ToolResult {
    ToolResult::error(
        &call.id,
        "user asked to revise the plan: the session is still in plan mode. Adjust the \
         steps and call exit_plan_mode again with the revised plan. No files were changed.",
    )
}
