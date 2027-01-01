use serde_json::{Map, Value};
use skarn_decision::{ActionClass, DecisionPhase, PolicyVerdict, RiskLevel, SnapshotCapturer};

use crate::chat_types::{ToolCall, ToolResult};

use super::super::tools::fs;
use super::super::ApprovalCard;
use super::args::{opt_bool, req_str};
use super::context::{PendingExecutionState, ToolContext};
use super::route::{build_tier1_explanation, evaluate_ctx_policy};
use super::types::{ToolDecisionTrace, ToolOutcome};

pub(super) fn route_write_file(
    ctx: &ToolContext,
    call: &ToolCall,
    args: &Map<String, Value>,
) -> Result<ToolOutcome, String> {
    let path = req_str(args, &call.name, "path")?;
    let content = req_str(args, &call.name, "content")?;
    match fs::plan_write(&ctx.root, &path, &content) {
        Ok((rel, diff)) => {
            let snapshot = SnapshotCapturer::capture(
                ctx.workspace_reader.as_ref(),
                &[rel.as_str()],
                super::super::session::now_millis(),
            )
            .map_err(|d| d.to_string())?;
            if snapshot
                .document_versions
                .get(&rel)
                .is_some_and(|doc| doc.dirty)
            {
                ctx.push_trace(ToolDecisionTrace::simple(
                    call.id.clone(),
                    "write_file",
                    RiskLevel::Medium,
                    DecisionPhase::Stale,
                    build_tier1_explanation(
                        "open_buffer_dirty",
                        vec![DecisionPhase::Snapshotted, DecisionPhase::Stale],
                    ),
                ));
                return Ok(ToolOutcome::Ready(ToolResult::error(
                    &call.id,
                    format!("cannot write `{rel}`: open editor buffer is dirty (OpenBufferDirty)"),
                )));
            }
            if let PolicyVerdict::Reject { reason_code } = evaluate_ctx_policy(
                ctx,
                &snapshot,
                ActionClass::FileEdit,
                RiskLevel::Medium,
                &rel,
            ) {
                ctx.push_trace(ToolDecisionTrace::simple(
                    call.id.clone(),
                    "write_file",
                    RiskLevel::Medium,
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
            let resolved = fs::resolve_rooted(&ctx.root, &rel)?;
            let pre = fs::capture_file_precondition(&resolved)?;
            let explanation = build_tier1_explanation(
                "file_write_planned",
                vec![
                    DecisionPhase::Snapshotted,
                    DecisionPhase::Routed,
                    DecisionPhase::SchemaValidated,
                    DecisionPhase::PolicyEvaluated,
                    DecisionPhase::ApprovalPending,
                ],
            );
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                "write_file",
                RiskLevel::Medium,
                DecisionPhase::ApprovalPending,
                explanation.clone(),
            ));
            ctx.pending_executions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(
                    call.id.clone(),
                    PendingExecutionState {
                        snapshot,
                        precondition: Some(pre),
                        action_id: "write_file".to_owned(),
                        action_class: ActionClass::FileEdit,
                        risk: RiskLevel::Medium,
                        target: rel.clone(),
                        target_paths: vec![rel.clone()],
                        explanation,
                    },
                );
            Ok(ToolOutcome::NeedsApproval(ApprovalCard::Diff {
                path: rel,
                diff,
            }))
        }
        Err(message) => {
            let blocked = fs::is_policy_path_rejection(&message);
            let result = if blocked {
                ToolResult::policy_blocked(&call.id, message)
            } else {
                ToolResult::error(&call.id, message)
            };
            Ok(ToolOutcome::Ready(result))
        }
    }
}

pub(super) fn route_edit_file(
    ctx: &ToolContext,
    call: &ToolCall,
    args: &Map<String, Value>,
) -> Result<ToolOutcome, String> {
    let path = req_str(args, &call.name, "path")?;
    let old_str = req_str(args, &call.name, "old_str")?;
    let new_str = req_str(args, &call.name, "new_str")?;
    let replace_all = opt_bool(args, &call.name, "replace_all")?.unwrap_or(false);
    match fs::plan_edit(&ctx.root, &path, &old_str, &new_str, replace_all) {
        Ok((rel, diff)) => {
            let snapshot = SnapshotCapturer::capture(
                ctx.workspace_reader.as_ref(),
                &[rel.as_str()],
                super::super::session::now_millis(),
            )
            .map_err(|d| d.to_string())?;
            if snapshot
                .document_versions
                .get(&rel)
                .is_some_and(|doc| doc.dirty)
            {
                ctx.push_trace(ToolDecisionTrace::simple(
                    call.id.clone(),
                    "edit_file",
                    RiskLevel::Medium,
                    DecisionPhase::Stale,
                    build_tier1_explanation(
                        "open_buffer_dirty",
                        vec![DecisionPhase::Snapshotted, DecisionPhase::Stale],
                    ),
                ));
                return Ok(ToolOutcome::Ready(ToolResult::error(
                    &call.id,
                    format!("cannot edit `{rel}`: open editor buffer is dirty (OpenBufferDirty)"),
                )));
            }
            if let PolicyVerdict::Reject { reason_code } = evaluate_ctx_policy(
                ctx,
                &snapshot,
                ActionClass::FileEdit,
                RiskLevel::Medium,
                &rel,
            ) {
                ctx.push_trace(ToolDecisionTrace::simple(
                    call.id.clone(),
                    "edit_file",
                    RiskLevel::Medium,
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
            let resolved = fs::resolve_rooted(&ctx.root, &rel)?;
            let pre = fs::capture_file_precondition(&resolved)?;
            let explanation = build_tier1_explanation(
                "file_edit_planned",
                vec![
                    DecisionPhase::Snapshotted,
                    DecisionPhase::Routed,
                    DecisionPhase::SchemaValidated,
                    DecisionPhase::PolicyEvaluated,
                    DecisionPhase::ApprovalPending,
                ],
            );
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                "edit_file",
                RiskLevel::Medium,
                DecisionPhase::ApprovalPending,
                explanation.clone(),
            ));
            ctx.pending_executions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(
                    call.id.clone(),
                    PendingExecutionState {
                        snapshot,
                        precondition: Some(pre),
                        action_id: "edit_file".to_owned(),
                        action_class: ActionClass::FileEdit,
                        risk: RiskLevel::Medium,
                        target: rel.clone(),
                        target_paths: vec![rel.clone()],
                        explanation,
                    },
                );
            Ok(ToolOutcome::NeedsApproval(ApprovalCard::Diff {
                path: rel,
                diff,
            }))
        }
        Err(message) => {
            let blocked = fs::is_policy_path_rejection(&message);
            let result = if blocked {
                ToolResult::policy_blocked(&call.id, message)
            } else {
                ToolResult::error(&call.id, message)
            };
            Ok(ToolOutcome::Ready(result))
        }
    }
}

pub(super) fn route_delete_file(
    ctx: &ToolContext,
    call: &ToolCall,
    args: &Map<String, Value>,
) -> Result<ToolOutcome, String> {
    let path = req_str(args, &call.name, "path")?;
    match fs::resolve_rooted(&ctx.root, &path) {
        Ok(resolved) => {
            let rel = fs::rel_display(&ctx.root, &resolved);
            let meta = std::fs::symlink_metadata(&resolved);
            match meta {
                Ok(m) if m.is_dir() => Ok(ToolOutcome::Ready(ToolResult::error(
                    &call.id,
                    format!("`{rel}` is a directory — delete_file deletes files only"),
                ))),
                Ok(_) => {
                    let snapshot = SnapshotCapturer::capture(
                        ctx.workspace_reader.as_ref(),
                        &[rel.as_str()],
                        super::super::session::now_millis(),
                    )
                    .map_err(|d| d.to_string())?;
                    if snapshot
                        .document_versions
                        .get(&rel)
                        .is_some_and(|doc| doc.dirty)
                    {
                        ctx.push_trace(ToolDecisionTrace::simple(
                            call.id.clone(),
                            "delete_file",
                            RiskLevel::High,
                            DecisionPhase::Stale,
                            build_tier1_explanation(
                                "open_buffer_dirty",
                                vec![DecisionPhase::Snapshotted, DecisionPhase::Stale],
                            ),
                        ));
                        return Ok(ToolOutcome::Ready(ToolResult::error(
                            &call.id,
                            format!(
                                "cannot delete `{rel}`: open editor buffer is dirty (OpenBufferDirty)"
                            ),
                        )));
                    }
                    if let PolicyVerdict::Reject { reason_code } = evaluate_ctx_policy(
                        ctx,
                        &snapshot,
                        ActionClass::FileDelete,
                        RiskLevel::High,
                        &rel,
                    ) {
                        ctx.push_trace(ToolDecisionTrace::simple(
                            call.id.clone(),
                            "delete_file",
                            RiskLevel::High,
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
                    let pre = fs::capture_file_precondition(&resolved)?;
                    let explanation = build_tier1_explanation(
                        "high_risk_requires_approval",
                        vec![
                            DecisionPhase::Snapshotted,
                            DecisionPhase::Routed,
                            DecisionPhase::SchemaValidated,
                            DecisionPhase::PolicyEvaluated,
                            DecisionPhase::ApprovalPending,
                        ],
                    );
                    ctx.push_trace(ToolDecisionTrace::simple(
                        call.id.clone(),
                        "delete_file",
                        RiskLevel::High,
                        DecisionPhase::ApprovalPending,
                        explanation.clone(),
                    ));
                    ctx.pending_executions
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(
                            call.id.clone(),
                            PendingExecutionState {
                                snapshot,
                                precondition: Some(pre),
                                action_id: "delete_file".to_owned(),
                                action_class: ActionClass::FileDelete,
                                risk: RiskLevel::High,
                                target: rel.clone(),
                                target_paths: vec![rel.clone()],
                                explanation,
                            },
                        );
                    Ok(ToolOutcome::NeedsApproval(ApprovalCard::Delete {
                        path: rel,
                    }))
                }
                Err(e) => Ok(ToolOutcome::Ready(ToolResult::error(
                    &call.id,
                    format!("cannot delete `{rel}`: {e}"),
                ))),
            }
        }
        Err(message) => {
            let blocked = fs::is_policy_path_rejection(&message);
            let result = if blocked {
                ToolResult::policy_blocked(&call.id, message)
            } else {
                ToolResult::error(&call.id, message)
            };
            Ok(ToolOutcome::Ready(result))
        }
    }
}
