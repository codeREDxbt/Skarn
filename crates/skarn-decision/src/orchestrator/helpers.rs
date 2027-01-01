use std::collections::BTreeMap;

use crate::types::{
    ActionClass, CandidateProbability, DecisionRequest, DecisionResult, DecisionType, RiskLevel,
};
use crate::validator::{ActionRegistry, ValidatedDecision};

pub(super) fn sorted_probabilities(map: &BTreeMap<String, f64>) -> Vec<CandidateProbability> {
    let mut out: Vec<CandidateProbability> = map
        .iter()
        .filter(|(_, p)| p.is_finite())
        .map(|(k, p)| CandidateProbability {
            label: k.clone(),
            probability: *p,
        })
        .collect();
    out.sort_by(|a, b| {
        b.probability
            .partial_cmp(&a.probability)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.label.cmp(&b.label))
    });
    out
}

pub(super) fn extract_policy_target(
    request: &DecisionRequest,
    validated: &ValidatedDecision,
    registry: &ActionRegistry,
) -> (ActionClass, RiskLevel, String, bool, Vec<String>) {
    match validated {
        ValidatedDecision::Action(act) => {
            let track_snapshot_file = matches!(
                act.action_id.as_str(),
                "read_file" | "write_file" | "edit_file" | "delete_file"
            );
            let paths = if track_snapshot_file {
                act.target_rel_path
                    .as_ref()
                    .map(|p| vec![p.clone()])
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            (
                act.action_class,
                act.effective_risk,
                act.target_rel_path
                    .clone()
                    .unwrap_or_else(|| act.action_id.clone()),
                act.is_mutating,
                paths,
            )
        }
        ValidatedDecision::Choice {
            option_id,
            action_id,
            effective_risk,
        } => {
            let class = action_id
                .as_deref()
                .and_then(|id| registry.get(id))
                .map(|s| s.action_class)
                .unwrap_or(ActionClass::ReadInspect);
            (class, *effective_risk, option_id.clone(), false, Vec::new())
        }
        ValidatedDecision::Binary { effective_risk, .. }
        | ValidatedDecision::Score { effective_risk, .. } => (
            ActionClass::ReadInspect,
            *effective_risk,
            request.task_type.clone(),
            false,
            Vec::new(),
        ),
    }
}

pub(super) fn build_tier1_deterministic_result(request: &DecisionRequest) -> DecisionResult {
    if let Some(action) = request.trusted_frame.allowed_actions.first() {
        let mut args = serde_json::Map::new();
        if let Some(ref target) = action.target_path {
            args.insert("path".to_owned(), serde_json::json!(target));
        }
        let mut probs = BTreeMap::new();
        probs.insert(action.action_id.clone(), 1.0);
        return DecisionResult {
            provider: "tier1-deterministic".to_owned(),
            model: "deterministic-ide".to_owned(),
            decision_type: DecisionType::Action,
            value: serde_json::json!({
                "action_id": action.action_id,
                "args": args,
            }),
            probabilities: probs,
            raw_confidence: 1.0,
            evidence_refs: Vec::new(),
            risk: action.risk,
            latency_ms: 1,
            reasoning_summary: None,
            validation_errors: Vec::new(),
            usage: None,
        };
    }

    DecisionResult {
        provider: "tier1-deterministic".to_owned(),
        model: "deterministic-ide".to_owned(),
        decision_type: DecisionType::Binary,
        value: serde_json::json!(true),
        probabilities: BTreeMap::new(),
        raw_confidence: 1.0,
        evidence_refs: Vec::new(),
        risk: RiskLevel::Low,
        latency_ms: 1,
        reasoning_summary: None,
        validation_errors: Vec::new(),
        usage: None,
    }
}
