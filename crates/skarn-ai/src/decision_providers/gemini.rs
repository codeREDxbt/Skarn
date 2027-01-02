//! Google Gemini Decisions API provider adapter.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Instant;

use serde::Deserialize;
use skarn_decision::{
    DecisionCancelToken, DecisionProvider, DecisionRequest, DecisionResult, ProviderError,
    ProviderLocality, ProviderUsage,
};

use super::common::{
    build_http_client, build_questions_payload, format_untrusted_evidence, infer_wire_primitive,
    map_http_status_error, normalize_answer_into_result, scrub_provider_msg, select_first_answer,
    validate_decision_endpoint_url, AnswerContext, GeminiTierMode,
};

pub const DEFAULT_GEMINI_DECISIONS_ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/decisions";
pub const DEFAULT_GEMINI_DECISIONS_MODEL: &str = "gemini-decision-1";

/// Paid Gemini Decisions input price: $0.10 per 1M input tokens ($0.00 output).
pub const GEMINI_DECISIONS_PAID_INPUT_USD_PER_M: f64 = 0.10;

#[derive(Clone)]
pub struct GeminiDecisionsConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub tier_mode: GeminiTierMode,
    pub free_tier_acknowledged: bool,
}

impl fmt::Debug for GeminiDecisionsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeminiDecisionsConfig")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &"[REDACTED]")
            .field("tier_mode", &self.tier_mode)
            .field("free_tier_acknowledged", &self.free_tier_acknowledged)
            .finish()
    }
}

pub struct GeminiDecisionsProvider {
    id: String,
    config: GeminiDecisionsConfig,
    http: reqwest::Client,
}

impl fmt::Debug for GeminiDecisionsProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeminiDecisionsProvider")
            .field("id", &self.id)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct GeminiDecisionsResponse {
    answers: serde_json::Value,
    #[serde(default)]
    usage: Option<GeminiUsageJson>,
}

#[derive(Deserialize)]
struct GeminiUsageJson {
    #[serde(default)]
    total_tokens: Option<u64>,
    #[serde(default)]
    total_input_tokens: Option<u64>,
    #[serde(default)]
    total_output_tokens: Option<u64>,
}

impl GeminiDecisionsProvider {
    pub fn new(config: GeminiDecisionsConfig) -> Self {
        Self {
            id: "gemini".to_owned(),
            config,
            http: build_http_client(),
        }
    }

    pub fn estimate_cost_usd(tier_mode: GeminiTierMode, total_input_tokens: u64) -> f64 {
        match tier_mode {
            GeminiTierMode::Paid => {
                (total_input_tokens as f64) * GEMINI_DECISIONS_PAID_INPUT_USD_PER_M / 1_000_000.0
            }
            GeminiTierMode::Free => 0.0,
        }
    }

    fn resolve_endpoint(&self) -> Result<String, ProviderError> {
        let base = if self.config.base_url.trim().is_empty() {
            DEFAULT_GEMINI_DECISIONS_ENDPOINT
        } else {
            self.config.base_url.trim()
        };
        let validated = validate_decision_endpoint_url(base)?;
        let s = validated.as_str().trim_end_matches('/');
        if s.ends_with("/v1beta/decisions") || s.ends_with("/decisions") {
            Ok(s.to_owned())
        } else {
            Ok(format!("{s}/v1beta/decisions"))
        }
    }

    pub async fn test_connection(
        &self,
        cancel: &DecisionCancelToken,
    ) -> Result<DecisionResult, ProviderError> {
        let probe = DecisionRequest {
            request_id: "gemini-connection-probe".to_owned(),
            task_type: "probe.noul".to_owned(),
            snapshot: skarn_decision::WorkspaceSnapshot {
                snapshot_id: "probe".to_owned(),
                workspace_root: ".".to_owned(),
                git_head: None,
                document_versions: BTreeMap::new(),
                workspace_trusted: false,
                trust_epoch: 1,
                local_only: false,
                captured_at_ms: 0,
            },
            trusted_frame: skarn_decision::TrustedFrame {
                question: "Health check: respond with calibrated boolean decision.".to_owned(),
                options: Vec::new(),
                allowed_actions: Vec::new(),
                permission_mode: skarn_decision::PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: Vec::new(),
            deadline_ms: 4000,
        };
        self.decide(&probe, cancel).await
    }
}

#[async_trait::async_trait]
impl DecisionProvider for GeminiDecisionsProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn locality(&self) -> ProviderLocality {
        ProviderLocality::Cloud
    }

    async fn decide(
        &self,
        request: &DecisionRequest,
        cancel: &DecisionCancelToken,
    ) -> Result<DecisionResult, ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        // Fail-closed Free-tier guard BEFORE any HTTP dispatch.
        if self.config.tier_mode == GeminiTierMode::Free && !self.config.free_tier_acknowledged {
            return Err(ProviderError::unavailable(
                "Gemini Decisions Free tier blocked: acknowledge Free-tier data retention and human-review terms in Settings -> Decision Providers or switch to Paid tier",
            ));
        }

        let key = self.config.api_key.trim();
        if key.is_empty() {
            return Err(ProviderError::unavailable(
                "Google Gemini Decisions API key is not configured",
            ));
        }

        let endpoint = self.resolve_endpoint()?;
        let model = if self.config.model.trim().is_empty() {
            DEFAULT_GEMINI_DECISIONS_MODEL
        } else {
            self.config.model.trim()
        };
        let primitive = infer_wire_primitive(request);
        let input_doc = serde_json::json!({
            "trusted_frame": {
                "task_type": request.task_type,
                "question": request.trusted_frame.question,
                "permission_mode": request.trusted_frame.permission_mode,
                "options": request.trusted_frame.options,
                "allowed_actions": request.trusted_frame.allowed_actions,
            },
            "untrusted_evidence": format_untrusted_evidence(request),
        });
        let payload = serde_json::json!({
            "model": model,
            "input": input_doc.to_string(),
            "questions": build_questions_payload(request, primitive),
        });

        let started = Instant::now();
        let send_fut = self
            .http
            .post(&endpoint)
            .header("x-goog-api-key", key)
            .header("Content-Type", "application/json")
            .json(&payload)
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = send_fut => res.map_err(|e| ProviderError::transport(scrub_provider_msg(&e.to_string(), key)))?,
        };
        let status = resp.status();
        let body_fut = resp.text();
        let body = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = body_fut => res.map_err(|e| ProviderError::transport(scrub_provider_msg(&e.to_string(), key)))?,
        };
        if !status.is_success() {
            return Err(map_http_status_error(
                "Gemini Decisions",
                status,
                &body,
                key,
            ));
        }

        let parsed: GeminiDecisionsResponse = serde_json::from_str(&body).map_err(|e| {
            ProviderError::invalid_output(scrub_provider_msg(
                &format!("invalid Gemini Decisions JSON response: {e}"),
                key,
            ))
        })?;
        let answer_val = select_first_answer(&parsed.answers)?;
        let usage = parsed.usage.map(|u| {
            let input_tokens = u.total_input_tokens.or(u.total_tokens).unwrap_or(0);
            let output_tokens = u.total_output_tokens.unwrap_or(0);
            ProviderUsage {
                input_tokens,
                output_tokens,
                estimated_cost_usd: Self::estimate_cost_usd(self.config.tier_mode, input_tokens),
            }
        });
        let latency_ms = started.elapsed().as_millis() as u64;

        normalize_answer_into_result(
            AnswerContext {
                provider_id: &self.id,
                model_id: model,
                request,
                primitive,
                api_key: key,
            },
            answer_val,
            latency_ms,
            usage,
        )
    }
}
