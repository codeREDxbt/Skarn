use std::sync::Mutex;

use serde_json::Value;
use skarn_decision::{
    evaluate_policy, ActionClass, CalibrationTable, DecisionPhase, ExecutionTier, PolicyVerdict,
    RiskLevel, RoutingExplanation, SnapshotCapturer, TurnFileChange, WorkspaceSnapshot,
};

use crate::chat_types::{ToolCall, ToolResult};

use super::super::tools::web;
use super::super::{plan, ApprovalCard};
use super::args::{
    disabled_by_policy, format_tool_error_with_schema, opt_bool, opt_str, parse_arguments,
    parse_question_card, parse_workflow, req_str,
};
use super::context::{PendingExecutionState, ToolContext};
use super::route_read::{route_fuzzy_find, route_list_dir, route_read_file, route_search_files};
use super::route_shell::route_bash;
use super::route_write::{route_delete_file, route_edit_file, route_write_file};
use super::types::{ToolDecisionTrace, ToolOutcome};

/// Route one tool call (§17.3's loop calls this for each `tool_calls`
/// entry, in order).
///
/// - Read tools and allowlisted bash run → [`ToolOutcome::Ready`].
/// - Side-effecting tools plan only → [`ToolOutcome::NeedsApproval`];
///   planning failures (bad path, missing old_str, oversize content) are
///   `Ready` **error results** — the model can correct them without a
///   card.
pub async fn execute_tool(ctx: &ToolContext, call: ToolCall) -> ToolOutcome {
    match route(ctx, &call).await {
        Ok(outcome) => outcome,
        Err(message) => {
            let formatted = format_tool_error_with_schema(&call.name, &message);
            ToolOutcome::Ready(ToolResult::error(&call.id, formatted))
        }
    }
}

pub(super) fn record_turn_change(
    turn_changes: &Mutex<Vec<TurnFileChange>>,
    change: TurnFileChange,
) {
    let mut guard = turn_changes
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = guard.iter_mut().find(|c| c.rel_path == change.rel_path) {
        existing.after_bytes = change.after_bytes;
    } else {
        guard.push(change);
    }
}

pub(super) fn build_tier1_explanation(
    reason_code: impl Into<String>,
    fsm_path: Vec<DecisionPhase>,
) -> RoutingExplanation {
    RoutingExplanation {
        trace_id: format!("trace-{}", uuid::Uuid::new_v4()),
        selected_tier: ExecutionTier::Tier1Deterministic,
        candidate_tiers: vec![ExecutionTier::Tier1Deterministic],
        candidate_providers: vec!["tier1-deterministic".to_owned()],
        provider_id: Some("tier1-deterministic".to_owned()),
        model_id: Some("deterministic-ide".to_owned()),
        hop_count: 0,
        privacy_blocked_cloud: false,
        reason_code: reason_code.into(),
        calibrated_threshold: None,
        raw_confidence: Some(1.0),
        fsm_path,
        usage: None,
        latency_ms: 0,
    }
}

pub(super) fn evaluate_ctx_policy(
    ctx: &ToolContext,
    snapshot: &WorkspaceSnapshot,
    action_class: ActionClass,
    risk: RiskLevel,
    target: &str,
) -> PolicyVerdict {
    let scoped = ctx
        .scoped_policy
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    evaluate_policy(
        ctx.effective_permission_mode(),
        snapshot,
        action_class,
        risk,
        target,
        None,
        None,
        &CalibrationTable::default(),
        &scoped,
    )
}

pub(super) fn is_workspace_filesystem_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "list_dir"
            | "fuzzy_find"
            | "search_files"
            | "write_file"
            | "edit_file"
            | "delete_file"
            | "bash"
            | "run_workflow"
    )
}

pub(super) fn no_project_attached_message(tool_name: &str) -> String {
    serde_json::json!({
        "error_code": "no_project_attached",
        "tool": tool_name,
        "action_required": "attach_project_folder",
        "message": format!(
            "No project folder is attached (No Project / Scratch mode). Ask the user to attach or select a project folder before calling `{tool_name}`."
        ),
    })
    .to_string()
}

async fn route(ctx: &ToolContext, call: &ToolCall) -> Result<ToolOutcome, String> {
    if ctx.cancel_token.is_cancelled() {
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            call.name.clone(),
            RiskLevel::Low,
            DecisionPhase::Cancelled,
            build_tier1_explanation("cancelled_before_routing", vec![DecisionPhase::Cancelled]),
        ));
        return Ok(ToolOutcome::Ready(ToolResult::error(
            &call.id,
            "action cancelled before execution",
        )));
    }
    if !ctx.has_workspace && is_workspace_filesystem_tool(&call.name) {
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            call.name.clone(),
            RiskLevel::Low,
            DecisionPhase::Rejected,
            build_tier1_explanation(
                "no_project_attached",
                vec![DecisionPhase::PolicyEvaluated, DecisionPhase::Rejected],
            ),
        ));
        return Ok(ToolOutcome::Ready(ToolResult::error(
            &call.id,
            no_project_attached_message(&call.name),
        )));
    }
    // §19.3: a child policy is structural on both router entry points.
    if let Some(policy) = ctx.policy {
        if !policy.allows(&call.name) {
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                call.name.clone(),
                RiskLevel::Medium,
                DecisionPhase::Rejected,
                build_tier1_explanation(
                    "subagent_policy_disabled",
                    vec![DecisionPhase::PolicyEvaluated, DecisionPhase::Rejected],
                ),
            ));
            return Ok(ToolOutcome::Ready(ToolResult::policy_blocked(
                &call.id,
                disabled_by_policy(&call.name, policy),
            )));
        }
    }
    // Phase 9b's structural gate. It sits before dispatch, so a planning
    // session cannot reach a write/delete/bash/workflow implementation at
    // all — allowlisted commands and pre-approvals included. Reads, web and
    // todo tools are not side-effecting and still run.
    if plan::is_planning(&ctx.plan) && plan::is_side_effecting_tool(&call.name) {
        ctx.push_trace(ToolDecisionTrace::simple(
            call.id.clone(),
            call.name.clone(),
            RiskLevel::Medium,
            DecisionPhase::Rejected,
            build_tier1_explanation(
                "plan_mode_readonly",
                vec![DecisionPhase::PolicyEvaluated, DecisionPhase::Rejected],
            ),
        ));
        return Ok(ToolOutcome::Ready(ToolResult::policy_blocked(
            &call.id,
            plan::plan_mode_rejection(&call.name),
        )));
    }
    let args = parse_arguments(&call.name, &call.arguments)?;

    match call.name.as_str() {
        // -- §17.1 read tools: no approval, straight to Ready -----------
        "read_file" => route_read_file(ctx, call, &args).await,
        "list_dir" => route_list_dir(ctx, call, &args),
        "fuzzy_find" => route_fuzzy_find(ctx, call, &args),
        "search_files" => route_search_files(ctx, call, &args),

        // -- §17.1 write tools: plan + snapshot + dirty-buffer guard -----
        "write_file" => route_write_file(ctx, call, &args),
        "edit_file" => route_edit_file(ctx, call, &args),
        "delete_file" => route_delete_file(ctx, call, &args),

        // -- §17.5 bash: allowlist auto-run, else a command card ---------
        "bash" => route_bash(ctx, call, &args).await,

        // -- Phase 5e's web tools: routed like any other tool; the SSRF
        // guard lives inside web_fetch itself (re-checked per redirect
        // hop) — the router adds no second filter --------------------
        "web_search" => {
            let query = req_str(&args, &call.name, "query")?;
            let mut result = web::web_search(&query, ctx.settings.brave_api_key.as_deref()).await;
            result.id = call.id.clone();
            Ok(ToolOutcome::Ready(result))
        }
        "web_fetch" => {
            let url = req_str(&args, &call.name, "url")?;
            let mut result = web::web_fetch(&url).await;
            result.id = call.id.clone();
            Ok(ToolOutcome::Ready(result))
        }

        // -- §18.1/§18.4: the card *is* the confirmation moment. Nothing
        // runs here, and a malformed plan is a model-visible error, not a
        // card the user must decode and deny -----------------------------
        "run_workflow" => {
            let plan = parse_workflow(&args, &call.name)?;
            let snapshot = SnapshotCapturer::capture(
                ctx.workspace_reader.as_ref(),
                &[],
                super::super::session::now_millis(),
            )
            .map_err(|d| d.to_string())?;
            if let PolicyVerdict::Reject { reason_code } = evaluate_ctx_policy(
                ctx,
                &snapshot,
                ActionClass::Workflow,
                RiskLevel::High,
                &plan.name,
            ) {
                ctx.push_trace(ToolDecisionTrace::simple(
                    call.id.clone(),
                    "run_workflow",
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
            let explanation = build_tier1_explanation(
                "high_risk_requires_approval",
                vec![
                    DecisionPhase::Snapshotted,
                    DecisionPhase::PolicyEvaluated,
                    DecisionPhase::ApprovalPending,
                ],
            );
            ctx.push_trace(ToolDecisionTrace::simple(
                call.id.clone(),
                "run_workflow",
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
                        precondition: None,
                        action_id: "run_workflow".to_owned(),
                        action_class: ActionClass::Workflow,
                        risk: RiskLevel::High,
                        target: plan.name.clone(),
                        target_paths: Vec::new(),
                        explanation,
                    },
                );
            Ok(ToolOutcome::NeedsApproval(ApprovalCard::Workflow {
                name: plan.name,
                script: plan.script,
                commands: plan.commands,
                max_cost_usd: plan.max_cost_usd,
            }))
        }
        "manage_todo" | "todo_write" => {
            let todos = if call.name == "manage_todo" {
                // The pre-9b alias. It shares storage semantics with
                // todo_write; a JSON-string payload is accepted because the
                // old schema declared `todos` as a string.
                match args.get("todos") {
                    Some(Value::String(raw)) => {
                        let parsed: Value = serde_json::from_str(raw).map_err(|e| {
                            format!(
                                "`manage_todo` is an alias for `todo_write`: pass `todos` as an \
                                 array of {{ title, status? }} objects (the string was not JSON: {e})"
                            )
                        })?;
                        plan::parse_todo_value(&parsed)?
                    }
                    Some(value) => plan::parse_todo_value(value)?,
                    None => {
                        return Err(
                            "`manage_todo` is an alias for `todo_write`: it requires `todos`"
                                .to_owned(),
                        )
                    }
                }
            } else {
                plan::parse_todos(&args)?
            };
            // Store first; the success body is rendered from the stored
            // list, never from the model's argument text.
            let mut session = plan::lock(&ctx.plan);
            session.todos = todos;
            let rendered = plan::render_todos(&session.todos);
            let count = session.todos.len();
            drop(session);
            Ok(ToolOutcome::Ready(ToolResult::success(
                &call.id,
                format!("Stored {count} todo(s) for this session.\n{rendered}"),
            )))
        }
        "todo_read" => {
            let snapshot = plan::snapshot(&ctx.plan);
            let phase = match snapshot.phase {
                plan::PlanPhase::Planning => "planning",
                plan::PlanPhase::Executing => "executing",
            };
            Ok(ToolOutcome::Ready(ToolResult::success(
                &call.id,
                format!(
                    "Plan phase: {phase}.\n{}",
                    plan::render_todos(&snapshot.todos)
                ),
            )))
        }

        // -- Phase 9b: plan mode. Entering is local session state (no
        // side effect outside the session); leaving is a plan card ---------
        "enter_plan_mode" => {
            let mut session = plan::lock(&ctx.plan);
            if session.phase != plan::PlanPhase::Planning {
                session.phase = plan::PlanPhase::Planning;
                session.plan = None;
            }
            let todo_count = session.todos.len();
            drop(session);
            Ok(ToolOutcome::Ready(ToolResult::success(
                &call.id,
                format!(
                    "Plan mode entered: writes, deletes, bash commands, and workflows are \
                     blocked until the plan is approved. Reads and todo tools still work. \
                     {todo_count} stored todo(s) were kept. Explore first, then call \
                     exit_plan_mode with the ordered steps."
                ),
            )))
        }
        "exit_plan_mode" => {
            if !plan::is_planning(&ctx.plan) {
                return Err(
                    "`exit_plan_mode` requires an active plan: call `enter_plan_mode` first"
                        .to_owned(),
                );
            }
            let draft = plan::parse_plan(&args)?;
            plan::lock(&ctx.plan).plan = Some(draft.clone());
            Ok(ToolOutcome::NeedsApproval(ApprovalCard::Plan {
                summary: draft.summary,
                steps: draft.steps,
            }))
        }

        // -- §17.1: the manifest is closed --------------------------------
        // -- Phase 9e: wait for background subagents (never spins) ----------
        "wait" => match (&ctx.subagents, &ctx.parent_session) {
            (Some(runtime), Some(parent)) => Ok(ToolOutcome::Ready(
                crate::agent::subagent::wait_tool_result(
                    runtime,
                    parent,
                    &call.id,
                    &call.arguments,
                )
                .await,
            )),
            _ => Ok(ToolOutcome::Ready(ToolResult::error(
                &call.id,
                "wait: no subagent runtime is attached to this turn",
            ))),
        },

        // -- §19.3: spawn / steer a child turn -----------------------------
        "spawn_subagent" => {
            let policy_raw = req_str(&args, &call.name, "policy")?;
            let policy = crate::agent::SubagentPolicy::parse(&policy_raw).ok_or_else(|| {
                format!(
                    "`spawn_subagent` policy `{policy_raw}` is not one of `read-only` or `full`"
                )
            })?;
            let mission = req_str(&args, &call.name, "mission")?;
            if mission.trim().is_empty() {
                return Ok(ToolOutcome::Ready(ToolResult::error(
                    &call.id,
                    "`spawn_subagent` needs a non-empty `mission`",
                )));
            }
            let background = opt_bool(&args, &call.name, "background")?.unwrap_or(false);
            let name = opt_str(&args, &call.name, "name")?;
            let (Some(runtime), Some(parent), Some(backend), Some(model), Some(caps)) = (
                ctx.subagents.clone(),
                ctx.parent_session.clone(),
                ctx.subagent_backend.clone(),
                ctx.subagent_model.clone(),
                ctx.subagent_caps.clone(),
            ) else {
                return Ok(ToolOutcome::Ready(ToolResult::error(
                    &call.id,
                    "subagents are not available in this turn",
                )));
            };
            let child_id = uuid::Uuid::new_v4().to_string();
            let mut request =
                crate::agent::subagent::SpawnRequest::new(&parent, &child_id, policy, mission);
            request = request.background(background);
            if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
                request = request.with_name(name);
            }
            match crate::agent::subagent_turn::spawn_child_turn(
                &runtime, request, backend, model, caps,
            ) {
                Ok(handle) if background => Ok(ToolOutcome::Ready(ToolResult::success(
                    &call.id,
                    format!(
                        "subagent `{}` started in the background (policy `{}`). Use `wait` with \
                         that id to collect its result.",
                        handle.child_id,
                        handle.policy.as_str()
                    ),
                ))),
                Ok(handle) => match runtime.wait_for_child(&handle.child_id).await {
                    Some(completion) => Ok(ToolOutcome::Ready(ToolResult::success(
                        &call.id,
                        crate::agent::subagent_turn::format_subagent_completion(&completion),
                    ))),
                    None => Ok(ToolOutcome::Ready(ToolResult::error(
                        &call.id,
                        format!("subagent `{}` ended without a result", handle.child_id),
                    ))),
                },
                Err(error) => Ok(ToolOutcome::Ready(ToolResult::error(
                    &call.id,
                    error.to_string(),
                ))),
            }
        }
        "send_message" => {
            let raw_id = req_str(&args, &call.name, "subagent_id")?;
            let message = req_str(&args, &call.name, "message")?;
            let Some(runtime) = ctx.subagents.as_ref() else {
                return Ok(ToolOutcome::Ready(ToolResult::error(
                    &call.id,
                    "subagents are not available in this turn",
                )));
            };
            match runtime.send_message(&raw_id, message) {
                Ok(()) => Ok(ToolOutcome::Ready(ToolResult::success(
                    &call.id,
                    format!("message queued for subagent `{raw_id}`"),
                ))),
                Err(error) => Ok(ToolOutcome::Ready(ToolResult::error(
                    &call.id,
                    error.to_string(),
                ))),
            }
        }
        "ask_user_question" => {
            let card = parse_question_card(&args, &call.name)?;
            Ok(ToolOutcome::NeedsApproval(ApprovalCard::Question(card)))
        }

        unknown => Err(format!(
            "unknown tool `{unknown}` — the tool manifest (§17.1) is fixed"
        )),
    }
}
