use std::sync::Arc;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::fsm::DecisionFsm;
use crate::policy::{evaluate_policy, PolicyVerdict, ScopedPolicyStore};
use crate::providers::{DecisionCancelToken, DecisionProvider};
use crate::scrub_secrets;
use crate::snapshot::{DriftReason, SnapshotRechecker, WorkspaceStateReader};
use crate::types::{
    ActionClass, CandidateProbability, DecisionPhase, DecisionRequest, DecisionResult,
    ExecutionTier, ProviderError, ProviderLocality, ProviderUsage, RoutingExplanation,
    ValidationError,
};
use crate::validator::{validate_decision_result, ValidatedDecision};

use super::helpers::{
    build_tier1_deterministic_result, extract_policy_target, sorted_probabilities,
};
use super::{
    ActionExecutor, ApprovalResponse, DecisionOrchestrator, DecisionOutcome, MAX_DECISION_HOPS,
    TIER2_CLOUD_MAX_DEADLINE_MS, TIER2_MAX_DEADLINE_MS,
};

pub(super) struct EvalContext<'a> {
    pub(super) request: &'a DecisionRequest,
    pub(super) tier1_proposal: Option<DecisionResult>,
    pub(super) state_reader: &'a dyn WorkspaceStateReader,
    pub(super) policy_store: &'a ScopedPolicyStore,
    pub(super) approval: Option<ApprovalResponse>,
    pub(super) executor: Option<&'a dyn ActionExecutor>,
    pub(super) cancel: &'a DecisionCancelToken,
}

impl DecisionOrchestrator {
    pub(super) async fn evaluate_internal(&self, ctx: EvalContext<'_>) -> DecisionOutcome {
        let EvalContext {
            request,
            tier1_proposal,
            state_reader,
            policy_store,
            approval,
            executor,
            cancel,
        } = ctx;
        let started = Instant::now();
        let trace_id = format!("trace-{}", Uuid::new_v4());
        let mut fsm = DecisionFsm::new();
        let mut hop_count: u8;
        let mut privacy_blocked_cloud = false;
        let mut candidate_tiers = Vec::new();
        let mut candidate_providers = Vec::new();
        let mut selected_tier = ExecutionTier::Tier2DecisionModel;
        let mut provider_id: Option<String> = None;
        let mut model_id: Option<String> = None;
        let mut calibrated_threshold: Option<f64> = None;
        let mut raw_confidence: Option<f64> = None;
        let mut usage: Option<ProviderUsage> = None;
        let mut candidate_probabilities: Vec<CandidateProbability> = Vec::new();

        let build_outcome = |phase: DecisionPhase,
                             selected_tier: ExecutionTier,
                             candidate_tiers: Vec<ExecutionTier>,
                             candidate_providers: Vec<String>,
                             provider_id: Option<String>,
                             model_id: Option<String>,
                             hop_count: u8,
                             privacy_blocked_cloud: bool,
                             reason_code: String,
                             calibrated_threshold: Option<f64>,
                             raw_confidence: Option<f64>,
                             usage: Option<ProviderUsage>,
                             candidate_probabilities: Vec<CandidateProbability>,
                             fsm: &DecisionFsm,
                             validated_decision: Option<ValidatedDecision>,
                             validation_errors: Vec<ValidationError>,
                             drift_reason: Option<DriftReason>,
                             execution_output: Option<String>,
                             executed: bool|
         -> DecisionOutcome {
            let scrubbed_errors = validation_errors
                .into_iter()
                .map(|e| ValidationError::new(e.code, e.field, e.message))
                .collect();
            DecisionOutcome {
                phase,
                explanation: RoutingExplanation {
                    trace_id: scrub_secrets(&trace_id),
                    selected_tier,
                    candidate_tiers,
                    candidate_providers: candidate_providers
                        .into_iter()
                        .map(|s| scrub_secrets(&s))
                        .collect(),
                    provider_id: provider_id.map(|s| scrub_secrets(&s)),
                    model_id: model_id.map(|s| scrub_secrets(&s)),
                    hop_count: hop_count.min(MAX_DECISION_HOPS),
                    privacy_blocked_cloud,
                    reason_code: scrub_secrets(&reason_code),
                    calibrated_threshold,
                    raw_confidence,
                    fsm_path: fsm.history().to_vec(),
                    usage,
                    latency_ms: started.elapsed().as_millis() as u64,
                },
                validated_decision,
                validation_errors: scrubbed_errors,
                candidate_probabilities,
                drift_reason,
                execution_output: execution_output.map(|s| scrub_secrets(&s)),
                executed,
            }
        };

        if cancel.is_cancelled() {
            let _ = fsm.transition(DecisionPhase::Cancelled);
            return build_outcome(
                DecisionPhase::Cancelled,
                ExecutionTier::Tier1Deterministic,
                candidate_tiers,
                candidate_providers,
                None,
                None,
                0,
                false,
                "cancelled_before_routing".to_owned(),
                None,
                None,
                None,
                Vec::new(),
                &fsm,
                None,
                Vec::new(),
                None,
                None,
                false,
            );
        }

        let _ = fsm.transition(DecisionPhase::Routed);

        // Tier 1 deterministic fast-path check
        let is_tier1 = request.task_type.starts_with("tier1")
            || tier1_proposal.is_some()
                && request.trusted_frame.allowed_actions.iter().all(|a| {
                    matches!(
                        a.action_class,
                        ActionClass::ReadInspect | ActionClass::CommandAllowlisted
                    )
                });

        let (validated, used_tier2_provider, verdict) = if is_tier1 {
            candidate_tiers.push(ExecutionTier::Tier1Deterministic);
            selected_tier = ExecutionTier::Tier1Deterministic;
            hop_count = 0;

            let synthetic = match tier1_proposal {
                Some(p) => p,
                None => build_tier1_deterministic_result(request),
            };
            candidate_probabilities = sorted_probabilities(&synthetic.probabilities);
            usage = synthetic.usage;
            let _ = fsm.transition(DecisionPhase::SchemaValidated);
            let validated = match validate_decision_result(request, &synthetic, &self.registry) {
                Ok(v) => v,
                Err(errs) => {
                    let _ = fsm.transition(DecisionPhase::Rejected);
                    return build_outcome(
                        DecisionPhase::Rejected,
                        selected_tier,
                        candidate_tiers,
                        candidate_providers,
                        provider_id,
                        model_id,
                        hop_count,
                        privacy_blocked_cloud,
                        "schema_or_capability_validation_failed".to_owned(),
                        None,
                        raw_confidence,
                        usage,
                        candidate_probabilities,
                        &fsm,
                        None,
                        errs,
                        None,
                        None,
                        false,
                    );
                }
            };
            let _ = fsm.transition(DecisionPhase::PolicyEvaluated);
            let (action_class, effective_risk, target, _, _) =
                extract_policy_target(request, &validated, &self.registry);
            let verdict = evaluate_policy(
                request.trusted_frame.permission_mode,
                &request.snapshot,
                action_class,
                effective_risk,
                &target,
                None,
                None,
                &self.calibration,
                policy_store,
            );
            (validated, None, verdict)
        } else {
            candidate_tiers.push(ExecutionTier::Tier2DecisionModel);
            candidate_tiers.push(ExecutionTier::Tier3GeneralLlm);

            let mut eligible_providers: Vec<Arc<dyn DecisionProvider>> = Vec::new();
            let enforce_local_only = request.snapshot.local_only || state_reader.local_only();
            for p in self.ordered_providers() {
                candidate_providers.push(p.id().to_owned());
                if enforce_local_only && p.locality() == ProviderLocality::Cloud {
                    privacy_blocked_cloud = true;
                    continue;
                }
                eligible_providers.push(p);
            }

            if eligible_providers.is_empty() {
                selected_tier = ExecutionTier::Tier3GeneralLlm;
                hop_count = 1;
                let reason = if privacy_blocked_cloud {
                    "blocked_by_local_only".to_owned()
                } else {
                    "no_eligible_tier2_provider".to_owned()
                };
                let _ = fsm.transition(DecisionPhase::Escalated);
                return build_outcome(
                    DecisionPhase::Escalated,
                    selected_tier,
                    candidate_tiers,
                    candidate_providers,
                    None,
                    None,
                    hop_count,
                    privacy_blocked_cloud,
                    reason,
                    None,
                    None,
                    None,
                    Vec::new(),
                    &fsm,
                    None,
                    Vec::new(),
                    None,
                    None,
                    false,
                );
            }

            hop_count = 0;
            let _ = fsm.transition(DecisionPhase::Inferred);

            let max_attempts = eligible_providers.len().min(usize::from(MAX_DECISION_HOPS));
            let mut settled: Option<(ValidatedDecision, String, PolicyVerdict)> = None;

            for (idx, provider) in eligible_providers.iter().take(max_attempts).enumerate() {
                // Re-check live privacy mode before every hop so a mid-flight toggle
                // to local-only blocks subsequent cloud providers.
                if (request.snapshot.local_only || state_reader.local_only())
                    && provider.locality() == ProviderLocality::Cloud
                {
                    privacy_blocked_cloud = true;
                    continue;
                }
                hop_count = (idx as u8) + 1;
                provider_id = Some(provider.id().to_owned());
                model_id = None;
                raw_confidence = None;
                usage = None;
                candidate_probabilities.clear();

                let max_deadline_ms = if provider.locality() == ProviderLocality::Cloud {
                    TIER2_CLOUD_MAX_DEADLINE_MS
                } else {
                    TIER2_MAX_DEADLINE_MS
                };
                let total_budget =
                    Duration::from_millis(request.deadline_ms.clamp(1, max_deadline_ms));
                let elapsed = started.elapsed();
                if elapsed >= total_budget {
                    selected_tier = ExecutionTier::Tier3GeneralLlm;
                    let _ = fsm.transition(DecisionPhase::Escalated);
                    return build_outcome(
                        DecisionPhase::Escalated,
                        selected_tier,
                        candidate_tiers,
                        candidate_providers,
                        provider_id,
                        model_id,
                        hop_count,
                        privacy_blocked_cloud,
                        "tier2_deadline_exhausted".to_owned(),
                        calibrated_threshold,
                        raw_confidence,
                        usage,
                        candidate_probabilities,
                        &fsm,
                        None,
                        Vec::new(),
                        None,
                        None,
                        false,
                    );
                }
                let deadline = total_budget - elapsed;
                let infer_res = tokio::select! {
                    _ = cancel.cancelled() => Err(ProviderError::Cancelled),
                    res = tokio::time::timeout(deadline, provider.decide(request, cancel)) => match res {
                        Ok(inner) => inner,
                        Err(_) => Err(ProviderError::Timeout { elapsed_ms: deadline.as_millis() as u64 }),
                    }
                };

                let res = match infer_res {
                    Ok(res) => res,
                    Err(ProviderError::Cancelled) => {
                        let _ = fsm.transition(DecisionPhase::Cancelled);
                        return build_outcome(
                            DecisionPhase::Cancelled,
                            ExecutionTier::Tier2DecisionModel,
                            candidate_tiers,
                            candidate_providers,
                            provider_id,
                            model_id,
                            hop_count,
                            privacy_blocked_cloud,
                            "cancelled_during_inference".to_owned(),
                            None,
                            None,
                            None,
                            Vec::new(),
                            &fsm,
                            None,
                            Vec::new(),
                            None,
                            None,
                            false,
                        );
                    }
                    Err(err) => {
                        let can_hop = idx + 1 < max_attempts;
                        if can_hop {
                            continue;
                        }
                        selected_tier = ExecutionTier::Tier3GeneralLlm;
                        let _ = fsm.transition(DecisionPhase::Escalated);
                        return build_outcome(
                            DecisionPhase::Escalated,
                            selected_tier,
                            candidate_tiers,
                            candidate_providers,
                            provider_id,
                            model_id,
                            hop_count,
                            privacy_blocked_cloud,
                            format!("tier2_escalated: {err}"),
                            None,
                            None,
                            None,
                            Vec::new(),
                            &fsm,
                            None,
                            Vec::new(),
                            None,
                            None,
                            false,
                        );
                    }
                };

                model_id = Some(res.model.clone());
                raw_confidence = Some(res.raw_confidence);
                usage = res.usage;
                candidate_probabilities = sorted_probabilities(&res.probabilities);

                let validated = match validate_decision_result(request, &res, &self.registry) {
                    Ok(v) => v,
                    Err(errs) => {
                        let _ = fsm.transition(DecisionPhase::SchemaValidated);
                        let _ = fsm.transition(DecisionPhase::Rejected);
                        return build_outcome(
                            DecisionPhase::Rejected,
                            selected_tier,
                            candidate_tiers,
                            candidate_providers,
                            provider_id,
                            model_id,
                            hop_count,
                            privacy_blocked_cloud,
                            "schema_or_capability_validation_failed".to_owned(),
                            None,
                            raw_confidence,
                            usage,
                            candidate_probabilities,
                            &fsm,
                            None,
                            errs,
                            None,
                            None,
                            false,
                        );
                    }
                };

                let (action_class, effective_risk, target, _, _) =
                    extract_policy_target(request, &validated, &self.registry);
                let verdict = evaluate_policy(
                    request.trusted_frame.permission_mode,
                    &request.snapshot,
                    action_class,
                    effective_risk,
                    &target,
                    Some(provider.id()),
                    raw_confidence,
                    &self.calibration,
                    policy_store,
                );

                if let PolicyVerdict::Escalate {
                    calibrated_threshold: thresh,
                    ..
                } = &verdict
                {
                    let can_hop = idx + 1 < max_attempts;
                    if can_hop {
                        calibrated_threshold = *thresh;
                        continue;
                    }
                }

                let _ = fsm.transition(DecisionPhase::SchemaValidated);
                let _ = fsm.transition(DecisionPhase::PolicyEvaluated);
                settled = Some((validated, provider.id().to_owned(), verdict));
                break;
            }

            let Some((validated, used_id, verdict)) = settled else {
                selected_tier = ExecutionTier::Tier3GeneralLlm;
                let _ = fsm.transition(DecisionPhase::Escalated);
                return build_outcome(
                    DecisionPhase::Escalated,
                    selected_tier,
                    candidate_tiers,
                    candidate_providers,
                    provider_id,
                    model_id,
                    hop_count,
                    privacy_blocked_cloud,
                    "tier2_exhausted_hops".to_owned(),
                    calibrated_threshold,
                    raw_confidence,
                    usage,
                    candidate_probabilities,
                    &fsm,
                    None,
                    Vec::new(),
                    None,
                    None,
                    false,
                );
            };
            (validated, Some(used_id), verdict)
        };

        let (_, _, _, is_mutating, target_paths) =
            extract_policy_target(request, &validated, &self.registry);

        let _ = used_tier2_provider;

        match verdict {
            PolicyVerdict::Reject { reason_code } => {
                let _ = fsm.transition(DecisionPhase::Rejected);
                return build_outcome(
                    DecisionPhase::Rejected,
                    selected_tier,
                    candidate_tiers,
                    candidate_providers,
                    provider_id,
                    model_id,
                    hop_count,
                    privacy_blocked_cloud,
                    reason_code,
                    calibrated_threshold,
                    raw_confidence,
                    usage,
                    candidate_probabilities,
                    &fsm,
                    Some(validated),
                    Vec::new(),
                    None,
                    None,
                    false,
                );
            }
            PolicyVerdict::Escalate {
                reason_code,
                calibrated_threshold: thresh,
            } => {
                calibrated_threshold = thresh;
                selected_tier = ExecutionTier::Tier3GeneralLlm;
                hop_count = hop_count.saturating_add(1).min(MAX_DECISION_HOPS);
                let _ = fsm.transition(DecisionPhase::Escalated);
                return build_outcome(
                    DecisionPhase::Escalated,
                    selected_tier,
                    candidate_tiers,
                    candidate_providers,
                    provider_id,
                    model_id,
                    hop_count,
                    privacy_blocked_cloud,
                    reason_code,
                    calibrated_threshold,
                    raw_confidence,
                    usage,
                    candidate_probabilities,
                    &fsm,
                    Some(validated),
                    Vec::new(),
                    None,
                    None,
                    false,
                );
            }
            PolicyVerdict::RequireApproval { reason_code } => {
                let _ = fsm.transition(DecisionPhase::ApprovalPending);
                if cancel.is_cancelled() {
                    let _ = fsm.transition(DecisionPhase::Cancelled);
                    return build_outcome(
                        DecisionPhase::Cancelled,
                        selected_tier,
                        candidate_tiers,
                        candidate_providers,
                        provider_id,
                        model_id,
                        hop_count,
                        privacy_blocked_cloud,
                        "cancelled_while_awaiting_approval".to_owned(),
                        calibrated_threshold,
                        raw_confidence,
                        usage,
                        candidate_probabilities,
                        &fsm,
                        Some(validated),
                        Vec::new(),
                        None,
                        None,
                        false,
                    );
                }
                match approval {
                    None => {
                        return build_outcome(
                            DecisionPhase::ApprovalPending,
                            selected_tier,
                            candidate_tiers,
                            candidate_providers,
                            provider_id,
                            model_id,
                            hop_count,
                            privacy_blocked_cloud,
                            reason_code,
                            calibrated_threshold,
                            raw_confidence,
                            usage,
                            candidate_probabilities,
                            &fsm,
                            Some(validated),
                            Vec::new(),
                            None,
                            None,
                            false,
                        );
                    }
                    Some(ApprovalResponse::Deny) => {
                        let _ = fsm.transition(DecisionPhase::Rejected);
                        return build_outcome(
                            DecisionPhase::Rejected,
                            selected_tier,
                            candidate_tiers,
                            candidate_providers,
                            provider_id,
                            model_id,
                            hop_count,
                            privacy_blocked_cloud,
                            "user_denied_approval".to_owned(),
                            calibrated_threshold,
                            raw_confidence,
                            usage,
                            candidate_probabilities,
                            &fsm,
                            Some(validated),
                            Vec::new(),
                            None,
                            None,
                            false,
                        );
                    }
                    Some(ApprovalResponse::ApproveOnce) => {
                        let _ = fsm.transition(DecisionPhase::SnapshotRechecked);
                    }
                }
            }
            PolicyVerdict::AutoProceed {
                calibrated_threshold: thresh,
                ..
            } => {
                calibrated_threshold = thresh;
                let _ = fsm.transition(DecisionPhase::SnapshotRechecked);
            }
        }

        // SnapshotRechecked (TOCTOU defense immediately before execution)
        if cancel.is_cancelled() {
            let _ = fsm.transition(DecisionPhase::Cancelled);
            return build_outcome(
                DecisionPhase::Cancelled,
                selected_tier,
                candidate_tiers,
                candidate_providers,
                provider_id,
                model_id,
                hop_count,
                privacy_blocked_cloud,
                "cancelled_before_snapshot_recheck".to_owned(),
                calibrated_threshold,
                raw_confidence,
                usage,
                candidate_probabilities,
                &fsm,
                Some(validated),
                Vec::new(),
                None,
                None,
                false,
            );
        }

        let target_path_refs: Vec<&str> = target_paths.iter().map(String::as_str).collect();
        if let Err(drift) = SnapshotRechecker::recheck(
            &request.snapshot,
            state_reader,
            &target_path_refs,
            is_mutating,
        ) {
            let _ = fsm.transition(DecisionPhase::Stale);
            return build_outcome(
                DecisionPhase::Stale,
                selected_tier,
                candidate_tiers,
                candidate_providers,
                provider_id,
                model_id,
                hop_count,
                privacy_blocked_cloud,
                "snapshot_drifted_mid_flight".to_owned(),
                calibrated_threshold,
                raw_confidence,
                usage,
                candidate_probabilities,
                &fsm,
                Some(validated),
                Vec::new(),
                Some(drift),
                None,
                false,
            );
        }

        let _ = fsm.transition(DecisionPhase::Executed);

        if let (Some(exec), ValidatedDecision::Action(ref act)) = (executor, &validated) {
            match exec.execute(act, request).await {
                Ok(out) => {
                    let _ = fsm.transition(DecisionPhase::Verified);
                    build_outcome(
                        DecisionPhase::Verified,
                        selected_tier,
                        candidate_tiers,
                        candidate_providers,
                        provider_id,
                        model_id,
                        hop_count,
                        privacy_blocked_cloud,
                        "verified_execution".to_owned(),
                        calibrated_threshold,
                        raw_confidence,
                        usage,
                        candidate_probabilities,
                        &fsm,
                        Some(validated),
                        Vec::new(),
                        None,
                        Some(out),
                        true,
                    )
                }
                Err(err) => {
                    let _ = fsm.transition(DecisionPhase::Failed);
                    build_outcome(
                        DecisionPhase::Failed,
                        selected_tier,
                        candidate_tiers,
                        candidate_providers,
                        provider_id,
                        model_id,
                        hop_count,
                        privacy_blocked_cloud,
                        format!("execution_failed: {err}"),
                        calibrated_threshold,
                        raw_confidence,
                        usage,
                        candidate_probabilities,
                        &fsm,
                        Some(validated),
                        Vec::new(),
                        None,
                        None,
                        false,
                    )
                }
            }
        } else {
            let _ = fsm.transition(DecisionPhase::Verified);
            build_outcome(
                DecisionPhase::Verified,
                selected_tier,
                candidate_tiers,
                candidate_providers,
                provider_id,
                model_id,
                hop_count,
                privacy_blocked_cloud,
                "verified_decision".to_owned(),
                calibrated_threshold,
                raw_confidence,
                usage,
                candidate_probabilities,
                &fsm,
                Some(validated),
                Vec::new(),
                None,
                None,
                true,
            )
        }
    }
}
