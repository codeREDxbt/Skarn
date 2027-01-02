//! Custom structured-decision HTTP provider adapter.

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
    validate_decision_endpoint_url, AnswerContext, CustomAuthHeaderMode, JevUsageJson,
};

#[derive(Clone)]
pub struct CustomDecisionConfig {
    pub endpoint_url: String,
    pub model_id: String,
    pub auth_header_mode: CustomAuthHeaderMode,
    pub api_key: String,
}

impl fmt::Debug for CustomDecisionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomDecisionConfig")
            .field("endpoint_url", &self.endpoint_url)
            .field("model_id", &self.model_id)
            .field("auth_header_mode", &self.auth_header_mode)
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

pub struct CustomDecisionProvider {
    id: String,
    config: CustomDecisionConfig,
    http: reqwest::Client,
}

impl fmt::Debug for CustomDecisionProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomDecisionProvider")
            .field("id", &self.id)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct CustomDecisionResponse {
    answers: serde_json::Value,
    #[serde(default)]
    usage: Option<JevUsageJson>,
}

impl CustomDecisionProvider {
    pub fn new(config: CustomDecisionConfig) -> Self {
        Self {
            id: "custom".to_owned(),
            config,
            http: build_http_client(),
        }
    }

    fn resolve_endpoint(&self) -> Result<String, ProviderError> {
        let validated = validate_decision_endpoint_url(&self.config.endpoint_url)?;
        let s = validated.as_str().trim_end_matches('/');
        if s.to_ascii_lowercase().ends_with("/chat/completions") {
            return Err(ProviderError::unavailable(
                "CustomDecisionProvider requires a structured-decision endpoint and never wraps /v1/chat/completions",
            ));
        }
        Ok(s.to_owned())
    }

    pub async fn test_connection(
        &self,
        cancel: &DecisionCancelToken,
    ) -> Result<DecisionResult, ProviderError> {
        let probe = DecisionRequest {
            request_id: "custom-connection-probe".to_owned(),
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
impl DecisionProvider for CustomDecisionProvider {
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
        let endpoint = self.resolve_endpoint()?;
        let model = self.config.model_id.trim();
        if model.is_empty() {
            return Err(ProviderError::unavailable(
                "Custom decision model_id is not configured",
            ));
        }
        let key = self.config.api_key.trim();
        let primitive = infer_wire_primitive(request);
        let payload = serde_json::json!({
            "model": model,
            "state": {
                "trusted_frame": {
                    "task_type": request.task_type,
                    "question": request.trusted_frame.question,
                    "permission_mode": request.trusted_frame.permission_mode,
                    "options": request.trusted_frame.options,
                    "allowed_actions": request.trusted_frame.allowed_actions,
                },
                "untrusted_evidence": format_untrusted_evidence(request),
            },
            "questions": build_questions_payload(request, primitive),
        });

        let mut req_builder = self
            .http
            .post(&endpoint)
            .header("Content-Type", "application/json");
        if !key.is_empty() {
            req_builder = match self.config.auth_header_mode {
                CustomAuthHeaderMode::Bearer => req_builder.bearer_auth(key),
                CustomAuthHeaderMode::XApiKey => req_builder.header("x-api-key", key),
            };
        }

        let started = Instant::now();
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = req_builder.json(&payload).send() => res.map_err(|e| ProviderError::transport(scrub_provider_msg(&e.to_string(), key)))?,
        };
        let status = resp.status();
        let body = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            res = resp.text() => res.map_err(|e| ProviderError::transport(scrub_provider_msg(&e.to_string(), key)))?,
        };
        if !status.is_success() {
            return Err(map_http_status_error("Custom Decision", status, &body, key));
        }

        let parsed: CustomDecisionResponse = serde_json::from_str(&body).map_err(|e| {
            ProviderError::invalid_output(scrub_provider_msg(
                &format!("invalid Custom Decision JSON response: {e}"),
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
