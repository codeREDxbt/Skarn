mod evaluate;
mod helpers;

use std::sync::Arc;

use crate::policy::{CalibrationTable, ScopedPolicyStore};
use crate::providers::{DecisionCancelToken, DecisionProvider};
use crate::snapshot::{DriftReason, WorkspaceStateReader};
use crate::types::{
    CandidateProbability, DecisionPhase, DecisionProviderPreference, DecisionRequest,
    DecisionResult, RoutingExplanation, ValidationError,
};
use crate::validator::{ActionRegistry, ValidatedAction, ValidatedDecision};

pub const MAX_DECISION_HOPS: u8 = 2;
pub const TIER1_DEADLINE_MS: u64 = 250;
pub const TIER2_MAX_DEADLINE_MS: u64 = 1500;
pub const TIER2_CLOUD_MAX_DEADLINE_MS: u64 = 5000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApprovalResponse {
    ApproveOnce,
    Deny,
}

#[async_trait::async_trait]
pub trait ActionExecutor: Send + Sync {
    async fn execute(
        &self,
        action: &ValidatedAction,
        request: &DecisionRequest,
    ) -> Result<String, String>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecisionOutcome {
    pub phase: DecisionPhase,
    pub explanation: RoutingExplanation,
    pub validated_decision: Option<ValidatedDecision>,
    pub validation_errors: Vec<ValidationError>,
    pub candidate_probabilities: Vec<CandidateProbability>,
    pub drift_reason: Option<DriftReason>,
    pub execution_output: Option<String>,
    pub executed: bool,
}

pub struct DecisionOrchestrator {
    registry: ActionRegistry,
    calibration: CalibrationTable,
    providers: Vec<Arc<dyn DecisionProvider>>,
    provider_order: Vec<String>,
}

impl DecisionOrchestrator {
    pub fn new(calibration: CalibrationTable, providers: Vec<Arc<dyn DecisionProvider>>) -> Self {
        Self {
            registry: ActionRegistry::default(),
            calibration,
            providers,
            provider_order: Vec::new(),
        }
    }

    pub fn with_registry(mut self, registry: ActionRegistry) -> Self {
        self.registry = registry;
        self
    }

    pub fn with_provider_order(mut self, provider_order: Vec<String>) -> Self {
        self.provider_order = provider_order;
        self
    }

    pub fn with_preferences(mut self, prefs: &DecisionProviderPreference) -> Self {
        self.provider_order = prefs.effective_order().to_vec();
        self
    }

    pub fn registry(&self) -> &ActionRegistry {
        &self.registry
    }

    fn ordered_providers(&self) -> Vec<Arc<dyn DecisionProvider>> {
        if self.provider_order.is_empty() {
            return self.providers.clone();
        }
        let mut out = Vec::with_capacity(self.providers.len());
        let mut used = vec![false; self.providers.len()];
        for wanted in &self.provider_order {
            for (idx, provider) in self.providers.iter().enumerate() {
                if !used[idx] && provider.id().eq_ignore_ascii_case(wanted) {
                    used[idx] = true;
                    out.push(Arc::clone(provider));
                }
            }
        }
        for (idx, provider) in self.providers.iter().enumerate() {
            if !used[idx] {
                out.push(Arc::clone(provider));
            }
        }
        out
    }

    /// Evaluate a `DecisionRequest` through the explicit Decision Lifecycle FSM:
    /// `Snapshotted -> Routed -> [Inferred] -> SchemaValidated -> PolicyEvaluated -> [ApprovalPending] -> SnapshotRechecked -> Executed -> Verified`
    /// with terminal aborts `Stale | Escalated | Rejected | Cancelled | Failed`.
    pub async fn evaluate(
        &self,
        request: &DecisionRequest,
        state_reader: &dyn WorkspaceStateReader,
        policy_store: &ScopedPolicyStore,
        approval: Option<ApprovalResponse>,
        executor: Option<&dyn ActionExecutor>,
        cancel: &DecisionCancelToken,
    ) -> DecisionOutcome {
        self.evaluate_internal(evaluate::EvalContext {
            request,
            tier1_proposal: None,
            state_reader,
            policy_store,
            approval,
            executor,
            cancel,
        })
        .await
    }

    /// Evaluate a deterministic Tier 1 action proposal (0 model hops) or route
    /// through Tier 2 providers if not Tier 1 eligible.
    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_with_tier1_proposal(
        &self,
        request: &DecisionRequest,
        tier1_proposal: Option<DecisionResult>,
        state_reader: &dyn WorkspaceStateReader,
        policy_store: &ScopedPolicyStore,
        approval: Option<ApprovalResponse>,
        executor: Option<&dyn ActionExecutor>,
        cancel: &DecisionCancelToken,
    ) -> DecisionOutcome {
        self.evaluate_internal(evaluate::EvalContext {
            request,
            tier1_proposal,
            state_reader,
            policy_store,
            approval,
            executor,
            cancel,
        })
        .await
    }
}
