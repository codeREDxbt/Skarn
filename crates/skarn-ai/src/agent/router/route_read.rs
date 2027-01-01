use serde_json::{Map, Value};
use skarn_decision::{
    ActionClass, DecisionPhase, DecisionRequest, DecisionResult, DecisionType, PolicyVerdict,
    RiskLevel, SnapshotCapturer, TrustedFrame,
};

use crate::chat_types::{ToolCall, ToolResult};

use super::super::tools::fs;
use super::args::{opt_u64, req_str};
use super::context::ToolContext;
use super::route::{build_tier1_explanation, evaluate_ctx_policy};
use super::types::{ToolDecisionTrace, ToolOutcome};

pub(super) async fn route_read_file(
    ctx: &ToolContext,
    call: &ToolCall,
    args: &Map<String, Value>,
) -> Result<ToolOutcome, String> {
    let path = req_str(args, &call.name, "path")?;
    let start_line = opt_u64(args, &call.name, "start_line")?;
    let end_line = opt_u64(args, &call.name, "end_line")?;
    let snap_paths: Vec<&str> = fs::resolve_rooted(&ctx.root, &path)
        .ok()
        .map(|_| vec![path.as_str()])
        .unwrap_or_default();
    let snapshot = SnapshotCapturer::capture(
        ctx.workspace_reader.as_ref(),
        &snap_paths,
        super::super::session::now_millis(),
    )
    .map_err(|d| d.to_string())?;
    if let PolicyVerdict::Reject { reason_code } = evaluate_ctx_policy(
        ctx,
        &snapshot,
        ActionClass::ReadInspect,
        RiskLevel::Low,
        &path,
    ) {
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            "read_file",
            RiskLevel::Low,
            DecisionPhase::Rejected,
            build_tier1_explanation(
                reason_code.clone(),
                vec![
                    DecisionPhase::Snapshotted,
                    DecisionPhase::Routed,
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
    // Also exercise DecisionOrchestrator for Tier 1 read telemetry when path is rooted.
    let orch_request = DecisionRequest {
        request_id: call.id.clone(),
        task_type: "tier1.read_file".to_owned(),
        snapshot,
        trusted_frame: TrustedFrame {
            question: "read_file".to_owned(),
            options: Vec::new(),
            allowed_actions: vec![skarn_decision::ActionDescriptor {
                action_id: "read_file".to_owned(),
                action_class: ActionClass::ReadInspect,
                risk: RiskLevel::Low,
                target_path: Some(path.clone()),
            }],
            permission_mode: ctx.effective_permission_mode(),
            rules_digest: None,
        },
        untrusted_evidence: Vec::new(),
        deadline_ms: skarn_decision::TIER1_DEADLINE_MS,
    };
    let mut tier1_args = Map::new();
    tier1_args.insert("path".to_owned(), Value::String(path.clone()));
    if let Some(s) = start_line {
        tier1_args.insert("start_line".to_owned(), Value::from(s));
    }
    if let Some(e) = end_line {
        tier1_args.insert("end_line".to_owned(), Value::from(e));
    }
    let tier1_proposal = DecisionResult {
        provider: "tier1-deterministic".to_owned(),
        model: "deterministic-ide".to_owned(),
        decision_type: DecisionType::Action,
        value: serde_json::json!({ "action_id": "read_file", "args": tier1_args }),
        probabilities: std::iter::once(("read_file".to_owned(), 1.0)).collect(),
        raw_confidence: 1.0,
        evidence_refs: Vec::new(),
        risk: RiskLevel::Low,
        latency_ms: 0,
        usage: None,
        reasoning_summary: None,
        validation_errors: Vec::new(),
    };
    let scoped_guard = ctx
        .scoped_policy
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let outcome = ctx
        .orchestrator
        .evaluate_with_tier1_proposal(
            &orch_request,
            Some(tier1_proposal),
            ctx.workspace_reader.as_ref(),
            &scoped_guard,
            None,
            None,
            &ctx.cancel_token,
        )
        .await;
    let result = fs::read_file(&ctx.root, &call.id, &path, start_line, end_line);
    let final_phase = if result.ok {
        outcome.phase
    } else {
        DecisionPhase::Failed
    };
    ctx.push_trace(ToolDecisionTrace {
        call_id: call.id.clone(),
        action_id: "read_file".to_owned(),
        risk: RiskLevel::Low,
        phase: final_phase,
        explanation: outcome.explanation,
        candidate_probabilities: outcome.candidate_probabilities,
        evidence_items: orch_request.untrusted_evidence,
        validation_errors: outcome.validation_errors,
        risk_reasons: Vec::new(),
    });
    Ok(ToolOutcome::Ready(result))
}

pub(super) fn route_list_dir(
    ctx: &ToolContext,
    call: &ToolCall,
    args: &Map<String, Value>,
) -> Result<ToolOutcome, String> {
    let path = req_str(args, &call.name, "path")?;
    let snapshot = SnapshotCapturer::capture(
        ctx.workspace_reader.as_ref(),
        &[],
        super::super::session::now_millis(),
    )
    .map_err(|d| d.to_string())?;
    if let PolicyVerdict::Reject { reason_code } = evaluate_ctx_policy(
        ctx,
        &snapshot,
        ActionClass::ReadInspect,
        RiskLevel::Low,
        &path,
    ) {
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            "list_dir",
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
    let result = fs::list_dir(&ctx.root, &call.id, &path);
    ctx.push_trace(ToolDecisionTrace::simple(
        call.id.clone(),
        "list_dir",
        RiskLevel::Low,
        if result.ok {
            DecisionPhase::Verified
        } else {
            DecisionPhase::Failed
        },
        build_tier1_explanation(
            "low_risk_read_auto",
            vec![
                DecisionPhase::Snapshotted,
                DecisionPhase::Routed,
                DecisionPhase::SchemaValidated,
                DecisionPhase::PolicyEvaluated,
                DecisionPhase::Executed,
                DecisionPhase::Verified,
            ],
        ),
    ));
    Ok(ToolOutcome::Ready(result))
}

pub(super) fn route_fuzzy_find(
    ctx: &ToolContext,
    call: &ToolCall,
    args: &Map<String, Value>,
) -> Result<ToolOutcome, String> {
    let query = req_str(args, &call.name, "query")?;
    let snapshot = SnapshotCapturer::capture(
        ctx.workspace_reader.as_ref(),
        &[],
        super::super::session::now_millis(),
    )
    .map_err(|d| d.to_string())?;
    if let PolicyVerdict::Reject { reason_code } = evaluate_ctx_policy(
        ctx,
        &snapshot,
        ActionClass::ReadInspect,
        RiskLevel::Low,
        &query,
    ) {
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            "fuzzy_find",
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
    let result = fs::fuzzy_find(&ctx.root, &call.id, &query);
    ctx.push_trace(ToolDecisionTrace::simple(
        call.id.clone(),
        "fuzzy_find",
        RiskLevel::Low,
        if result.ok {
            DecisionPhase::Verified
        } else {
            DecisionPhase::Failed
        },
        build_tier1_explanation(
            "low_risk_read_auto",
            vec![
                DecisionPhase::Snapshotted,
                DecisionPhase::Routed,
                DecisionPhase::Executed,
                DecisionPhase::Verified,
            ],
        ),
    ));
    Ok(ToolOutcome::Ready(result))
}

pub(super) fn route_search_files(
    ctx: &ToolContext,
    call: &ToolCall,
    args: &Map<String, Value>,
) -> Result<ToolOutcome, String> {
    let query = req_str(args, &call.name, "query")?;
    let snapshot = SnapshotCapturer::capture(
        ctx.workspace_reader.as_ref(),
        &[],
        super::super::session::now_millis(),
    )
    .map_err(|d| d.to_string())?;
    if let PolicyVerdict::Reject { reason_code } = evaluate_ctx_policy(
        ctx,
        &snapshot,
        ActionClass::ReadInspect,
        RiskLevel::Low,
        &query,
    ) {
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            "search_files",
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
    let result = fs::search_files(&ctx.root, &call.id, &query);
    ctx.push_trace(ToolDecisionTrace::simple(
        call.id.clone(),
        "search_files",
        RiskLevel::Low,
        if result.ok {
            DecisionPhase::Verified
        } else {
            DecisionPhase::Failed
        },
        build_tier1_explanation(
            "low_risk_read_auto",
            vec![
                DecisionPhase::Snapshotted,
                DecisionPhase::Routed,
                DecisionPhase::Executed,
                DecisionPhase::Verified,
            ],
        ),
    ));
    Ok(ToolOutcome::Ready(result))
}
