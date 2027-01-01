use std::collections::BTreeMap;
use std::sync::Arc;

use crate::providers::{DecisionCancelToken, DecisionProvider};
use crate::types::{
    DecisionRequest, DecisionResult, DecisionType, PermissionMode, ProviderError, ProviderLocality,
    ProviderUsage, RiskLevel, TrustedFrame, WorkspaceSnapshot,
};

use super::types::{
    LayaError, LayaHealthStatus, LayaInstallProfile, LayaRuntimeAdapter, LayaSelfTestReport,
};
use super::DEV_MOCK_LAYA_VERSION;

/// Deterministic in-process Laya adapter for Stage 4 end-to-end flows,
/// self-tests, and offline A/B evaluation until official signed binaries ship.
/// Never reads or uploads workspace source code.
pub struct DevMockLayaRuntimeAdapter {
    id: String,
    model: String,
    profile: LayaInstallProfile,
    warmed_up: Arc<std::sync::atomic::AtomicBool>,
    killed: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for DevMockLayaRuntimeAdapter {
    fn default() -> Self {
        Self::new(LayaInstallProfile::Recommended)
    }
}

impl DevMockLayaRuntimeAdapter {
    pub fn new(profile: LayaInstallProfile) -> Self {
        let model = match profile {
            LayaInstallProfile::GpuAccelerated => "laya-decision-1b-gpu".to_owned(),
            LayaInstallProfile::CpuOnly => "laya-decision-1b-cpu-q4".to_owned(),
            LayaInstallProfile::CustomModel => "laya-decision-custom".to_owned(),
            LayaInstallProfile::Recommended | LayaInstallProfile::NotNow => {
                "laya-decision-1b-dev".to_owned()
            }
        };
        Self {
            id: "laya".to_owned(),
            model,
            profile,
            warmed_up: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            killed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn profile(&self) -> LayaInstallProfile {
        self.profile
    }
}

#[async_trait::async_trait]
impl DecisionProvider for DevMockLayaRuntimeAdapter {
    fn id(&self) -> &str {
        &self.id
    }

    fn locality(&self) -> ProviderLocality {
        ProviderLocality::Local
    }

    async fn decide(
        &self,
        request: &DecisionRequest,
        cancel: &DecisionCancelToken,
    ) -> Result<DecisionResult, ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        if self.killed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ProviderError::unavailable("laya runtime was terminated"));
        }

        let usage = Some(ProviderUsage {
            input_tokens: 0,
            output_tokens: 0,
            estimated_cost_usd: 0.0,
        });

        // Deterministic closed-ended selection strictly bound to `trusted_frame`.
        if let Some(action) = request.trusted_frame.allowed_actions.first() {
            let mut args = serde_json::Map::new();
            if let Some(ref target) = action.target_path {
                args.insert("path".to_owned(), serde_json::json!(target));
            }
            match action.action_id.as_str() {
                "write_file" => {
                    args.entry("path".to_owned())
                        .or_insert_with(|| serde_json::json!("src/lib.rs"));
                    args.insert(
                        "content".to_owned(),
                        serde_json::json!("// laya local proposal\n"),
                    );
                }
                "bash_allowlisted" => {
                    args.insert("command".to_owned(), serde_json::json!("git status"));
                }
                "bash_gated" => {
                    args.insert("command".to_owned(), serde_json::json!("cargo check"));
                }
                "run_workflow" => {
                    args.insert("workflow_id".to_owned(), serde_json::json!("default_check"));
                }
                _ => {}
            }
            let conf = if request.task_type.contains("uncertain") || action.risk >= RiskLevel::High
            {
                0.92
            } else {
                0.91
            };
            let mut probs = BTreeMap::new();
            probs.insert(action.action_id.clone(), conf);
            return Ok(DecisionResult {
                provider: self.id.clone(),
                model: self.model.clone(),
                decision_type: DecisionType::Action,
                value: serde_json::json!({
                    "action_id": action.action_id,
                    "args": args,
                }),
                probabilities: probs,
                raw_confidence: conf,
                evidence_refs: request
                    .untrusted_evidence
                    .iter()
                    .take(2)
                    .map(|e| e.id.clone())
                    .collect(),
                risk: action.risk,
                latency_ms: 18,
                reasoning_summary: Some("local laya deterministic decision".to_owned()),
                validation_errors: Vec::new(),
                usage,
            });
        }

        if !request.trusted_frame.options.is_empty() {
            let mut probs = BTreeMap::new();
            let n = request.trusted_frame.options.len();
            let top_prob = if n == 1 { 1.0 } else { 0.86 };
            let tail_prob = if n > 1 {
                (1.0 - top_prob) / ((n - 1) as f64)
            } else {
                0.0
            };
            for (idx, opt) in request.trusted_frame.options.iter().enumerate() {
                probs.insert(opt.id.clone(), if idx == 0 { top_prob } else { tail_prob });
            }
            let best = &request.trusted_frame.options[0];
            return Ok(DecisionResult {
                provider: self.id.clone(),
                model: self.model.clone(),
                decision_type: DecisionType::Choice,
                value: serde_json::json!(best.id),
                probabilities: probs,
                raw_confidence: top_prob,
                evidence_refs: Vec::new(),
                risk: RiskLevel::Low,
                latency_ms: 16,
                reasoning_summary: Some("local laya choice evaluation".to_owned()),
                validation_errors: Vec::new(),
                usage,
            });
        }

        if request.task_type.contains("score") {
            let mut probs = BTreeMap::new();
            probs.insert("1".to_owned(), 0.15);
            probs.insert("2".to_owned(), 0.85);
            return Ok(DecisionResult {
                provider: self.id.clone(),
                model: self.model.clone(),
                decision_type: DecisionType::Score,
                value: serde_json::json!(0.85),
                probabilities: probs,
                raw_confidence: 0.85,
                evidence_refs: Vec::new(),
                risk: RiskLevel::Low,
                latency_ms: 15,
                reasoning_summary: Some("local laya score evaluation".to_owned()),
                validation_errors: Vec::new(),
                usage,
            });
        }

        let mut probs = BTreeMap::new();
        probs.insert("true".to_owned(), 0.90);
        probs.insert("false".to_owned(), 0.10);
        Ok(DecisionResult {
            provider: self.id.clone(),
            model: self.model.clone(),
            decision_type: DecisionType::Binary,
            value: serde_json::json!(true),
            probabilities: probs,
            raw_confidence: 0.90,
            evidence_refs: Vec::new(),
            risk: RiskLevel::Low,
            latency_ms: 14,
            reasoning_summary: Some("local laya binary evaluation".to_owned()),
            validation_errors: Vec::new(),
            usage,
        })
    }
}

#[async_trait::async_trait]
impl LayaRuntimeAdapter for DevMockLayaRuntimeAdapter {
    async fn warm_up(&self, cancel: &DecisionCancelToken) -> Result<(), LayaError> {
        if cancel.is_cancelled() {
            return Err(LayaError::Cancelled);
        }
        self.killed
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.warmed_up
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn self_test(
        &self,
        cancel: &DecisionCancelToken,
    ) -> Result<LayaSelfTestReport, LayaError> {
        let started = std::time::Instant::now();
        self.warm_up(cancel).await?;

        let base_snapshot = WorkspaceSnapshot {
            snapshot_id: "laya-selftest".to_owned(),
            workspace_root: ".".to_owned(),
            git_head: None,
            document_versions: BTreeMap::new(),
            workspace_trusted: true,
            trust_epoch: 1,
            local_only: true,
            captured_at_ms: 0,
        };

        // 1. Binary sanity probe
        let bin_req = DecisionRequest {
            request_id: "selftest-binary".to_owned(),
            task_type: "selftest.binary".to_owned(),
            snapshot: base_snapshot.clone(),
            trusted_frame: TrustedFrame {
                question: "Is local self-test active?".to_owned(),
                options: Vec::new(),
                allowed_actions: Vec::new(),
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: Vec::new(),
            deadline_ms: 500,
        };
        let bin_res = self
            .decide(&bin_req, cancel)
            .await
            .map_err(|e| LayaError::runtime(e.to_string()))?;
        if bin_res.decision_type != DecisionType::Binary || !bin_res.raw_confidence.is_finite() {
            return Err(LayaError::runtime(
                "binary self-test probe returned invalid result",
            ));
        }

        // 2. Choice sanity probe
        let choice_req = DecisionRequest {
            request_id: "selftest-choice".to_owned(),
            task_type: "selftest.choice".to_owned(),
            snapshot: base_snapshot.clone(),
            trusted_frame: TrustedFrame {
                question: "Pick safe probe".to_owned(),
                options: vec![
                    crate::types::DecisionOption {
                        id: "opt_a".to_owned(),
                        label: "Safe inspect".to_owned(),
                        action_id: None,
                    },
                    crate::types::DecisionOption {
                        id: "opt_b".to_owned(),
                        label: "Defer".to_owned(),
                        action_id: None,
                    },
                ],
                allowed_actions: Vec::new(),
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: Vec::new(),
            deadline_ms: 500,
        };
        let choice_res = self
            .decide(&choice_req, cancel)
            .await
            .map_err(|e| LayaError::runtime(e.to_string()))?;
        if choice_res.decision_type != DecisionType::Choice {
            return Err(LayaError::runtime(
                "choice self-test probe returned wrong type",
            ));
        }

        // 3. Score sanity probe
        let score_req = DecisionRequest {
            request_id: "selftest-score".to_owned(),
            task_type: "selftest.score".to_owned(),
            snapshot: base_snapshot,
            trusted_frame: TrustedFrame {
                question: "Score readiness".to_owned(),
                options: Vec::new(),
                allowed_actions: Vec::new(),
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: Vec::new(),
            deadline_ms: 500,
        };
        let score_res = self
            .decide(&score_req, cancel)
            .await
            .map_err(|e| LayaError::runtime(e.to_string()))?;
        if score_res.decision_type != DecisionType::Score {
            return Err(LayaError::runtime(
                "score self-test probe returned wrong type",
            ));
        }

        Ok(LayaSelfTestReport {
            passed: true,
            checks_run: 3,
            latency_ms: started.elapsed().as_millis() as u64,
            detail: format!(
                "DevMockLayaRuntimeAdapter ({}) passed 3/3 probes",
                self.model
            ),
        })
    }

    async fn health_check(&self) -> Result<LayaHealthStatus, LayaError> {
        let ready = !self.killed.load(std::sync::atomic::Ordering::SeqCst);
        Ok(LayaHealthStatus {
            ready,
            version: DEV_MOCK_LAYA_VERSION.to_owned(),
            detail: if self.warmed_up.load(std::sync::atomic::Ordering::SeqCst) {
                "warmed up".to_owned()
            } else {
                "idle".to_owned()
            },
        })
    }

    fn hard_kill(&self) -> Result<(), LayaError> {
        self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
        self.warmed_up
            .store(false, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}
