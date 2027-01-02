//! TypeSafe Jev decision provider adapter.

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
    validate_decision_endpoint_url, AnswerContext, JevUsageJson,
};

pub const DEFAULT_JEV_ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
pub const DEFAULT_JEV_MODEL: &str = "jev-latest";

#[derive(Clone)]
pub struct JevConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

impl fmt::Debug for JevConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JevConfig")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

pub struct JevDecisionProvider {
    id: String,
    config: JevConfig,
    http: reqwest::Client,
}

impl fmt::Debug for JevDecisionProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JevDecisionProvider")
            .field("id", &self.id)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct JevResponse {
    answers: serde_json::Value,
    #[serde(default)]
    usage: Option<JevUsageJson>,
}

impl JevDecisionProvider {
    pub fn new(config: JevConfig) -> Self {
        Self {
            id: "jev".to_owned(),
            config,
            http: build_http_client(),
        }
    }

    fn resolve_endpoint(&self) -> Result<String, ProviderError> {
        let base = if self.config.base_url.trim().is_empty() {
            DEFAULT_JEV_ENDPOINT
        } else {
            self.config.base_url.trim()
        };
        let validated = validate_decision_endpoint_url(base)?;
        let s = validated.as_str().trim_end_matches('/');
        if s.ends_with("/v1/systemone") {
            Ok(s.to_owned())
        } else {
            Ok(format!("{s}/v1/systemone"))
        }
    }

    pub async fn test_connection(
        &self,
        cancel: &DecisionCancelToken,
    ) -> Result<DecisionResult, ProviderError> {
        let probe = DecisionRequest {
            request_id: "jev-connection-probe".to_owned(),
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
impl DecisionProvider for JevDecisionProvider {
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
        let key = self.config.api_key.trim();
        if key.is_empty() {
            return Err(ProviderError::unavailable(
                "TypeSafe Jev API key is not configured",
            ));
        }
        let endpoint = self.resolve_endpoint()?;
        let model = if self.config.model.trim().is_empty() {
            DEFAULT_JEV_MODEL
        } else {
            self.config.model.trim()
        };
        let primitive = infer_wire_primitive(request);
        let state = serde_json::json!({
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
            "state": state,
            "questions": build_questions_payload(request, primitive),
        });

        let started = Instant::now();
        let send_fut = self
            .http
            .post(&endpoint)
            .bearer_auth(key)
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
            return Err(map_http_status_error("Jev", status, &body, key));
        }

        let parsed: JevResponse = serde_json::from_str(&body).map_err(|e| {
            ProviderError::invalid_output(scrub_provider_msg(
                &format!("invalid Jev JSON response: {e}"),
                key,
            ))
        })?;
        let answer_val = select_first_answer(&parsed.answers)?;
        let usage = parsed.usage.map(|u| ProviderUsage {
            input_tokens: u.input_tokens.unwrap_or(0),
            output_tokens: u.output_tokens.unwrap_or(0),
            estimated_cost_usd: 0.0,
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
