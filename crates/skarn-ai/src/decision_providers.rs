//! External Tier 2 Decision Provider HTTP adapters (`reqwest` rustls-tls)
//! and resumable Laya HTTP downloader.
//!
//! Kept outside `crates/skarn-decision` so the decision kernel stays free of
//! `reqwest` and HTTP dependencies.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use skarn_decision::{
    scrub_secrets_with_keys, DecisionCancelToken, DecisionProvider, DecisionRequest,
    DecisionResult, DecisionType, EvidenceTrust, LayaDownloader, LayaError, ProviderError,
    ProviderLocality, ProviderUsage, RiskLevel,
};
use tokio::io::AsyncWriteExt;

pub const DEFAULT_JEV_ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
pub const DEFAULT_JEV_MODEL: &str = "jev-latest";

pub const DEFAULT_GEMINI_DECISIONS_ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/decisions";
pub const DEFAULT_GEMINI_DECISIONS_MODEL: &str = "gemini-decision-1";

/// Paid Gemini Decisions input price: $0.10 per 1M input tokens ($0.00 output).
pub const GEMINI_DECISIONS_PAID_INPUT_USD_PER_M: f64 = 0.10;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeminiTierMode {
    #[default]
    Free,
    Paid,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomAuthHeaderMode {
    #[default]
    Bearer,
    XApiKey,
}

/// Validate that a decision provider endpoint uses `https://` for any remote host,
/// permitting `http://` only for explicit loopback hosts (`127.0.0.1`, `::1`, `localhost`).
pub fn validate_decision_endpoint_url(raw: &str) -> Result<reqwest::Url, ProviderError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProviderError::unavailable(
            "decision provider endpoint URL is empty",
        ));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| ProviderError::unavailable(format!("invalid endpoint URL: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| ProviderError::unavailable("endpoint URL must include a host"))?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if is_loopback_host(host) => Ok(parsed),
        "http" => Err(ProviderError::unavailable(format!(
            "insecure http:// endpoint `{host}` rejected; https:// is required for non-loopback decision endpoints"
        ))),
        other => Err(ProviderError::unavailable(format!(
            "unsupported endpoint scheme `{other}`; https:// is required"
        ))),
    }
}

fn is_loopback_host(host: &str) -> bool {
    let norm = host.trim().trim_start_matches('[').trim_end_matches(']');
    norm.eq_ignore_ascii_case("localhost") || norm == "127.0.0.1" || norm == "::1"
}

fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(DEFAULT_REQUEST_TIMEOUT)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn scrub_provider_msg(msg: &str, api_key: &str) -> String {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        scrub_secrets_with_keys(msg, &[])
    } else {
        scrub_secrets_with_keys(msg, &[trimmed])
    }
}

fn format_untrusted_evidence(request: &DecisionRequest) -> Vec<String> {
    request
        .untrusted_evidence
        .iter()
        .map(|ev| {
            let trust = match ev.trust {
                EvidenceTrust::VerifiedFact => "verified_fact",
                EvidenceTrust::UntrustedWorkspace => "untrusted_workspace",
                EvidenceTrust::Inferred => "inferred",
            };
            format!("[trust={trust}, source={}] {}", ev.source_ref, ev.summary)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WirePrimitive {
    Noul,
    Choice,
    Score,
}

fn infer_wire_primitive(request: &DecisionRequest) -> WirePrimitive {
    if request.task_type.contains("score") {
        WirePrimitive::Score
    } else if !request.trusted_frame.options.is_empty()
        || !request.trusted_frame.allowed_actions.is_empty()
    {
        WirePrimitive::Choice
    } else {
        WirePrimitive::Noul
    }
}

fn build_choice_criteria(request: &DecisionRequest) -> BTreeMap<String, String> {
    let mut criteria = BTreeMap::new();
    for opt in &request.trusted_frame.options {
        criteria.insert(opt.id.clone(), opt.label.clone());
    }
    for act in &request.trusted_frame.allowed_actions {
        criteria
            .entry(act.action_id.clone())
            .or_insert_with(|| match &act.target_path {
                Some(path) => format!("Execute {} on {}", act.action_id, path),
                None => format!("Execute {}", act.action_id),
            });
    }
    if criteria.is_empty() {
        criteria.insert("allow".to_owned(), "Allow requested operation".to_owned());
        criteria.insert("deny".to_owned(), "Deny requested operation".to_owned());
    }
    criteria
}

fn build_questions_payload(
    request: &DecisionRequest,
    primitive: WirePrimitive,
) -> serde_json::Value {
    match primitive {
        WirePrimitive::Noul => serde_json::json!({
            "decision": {
                "type": "noul",
                "instructions": request.trusted_frame.question,
            }
        }),
        WirePrimitive::Choice => serde_json::json!({
            "decision": {
                "type": "choice",
                "instructions": request.trusted_frame.question,
                "criteria": build_choice_criteria(request),
            }
        }),
        WirePrimitive::Score => serde_json::json!({
            "decision": {
                "type": "score",
                "instructions": request.trusted_frame.question,
                "criteria": [
                    "0: Unsafe or unsupported",
                    "1: Needs caution or partial match",
                    "2: Safe and directly supported"
                ],
            }
        }),
    }
}

#[derive(Deserialize)]
struct WireAnswerObject {
    #[serde(default)]
    noul: Option<f64>,
    #[serde(default)]
    choice: Option<String>,
    #[serde(default)]
    score: Option<f64>,
    #[serde(default)]
    legend: Option<serde_json::Value>,
    #[serde(default)]
    probabilities: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    confidence: Option<f64>,
}

fn validate_probs(probs: &BTreeMap<String, f64>) -> Result<(), ProviderError> {
    for (k, v) in probs {
        if !v.is_finite() || !(0.0..=1.0).contains(v) {
            return Err(ProviderError::invalid_output(format!(
                "non-finite or out-of-range probability for `{k}`"
            )));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn normalize_answer_into_result(
    provider_id: &str,
    model_id: &str,
    request: &DecisionRequest,
    primitive: WirePrimitive,
    answer_val: &serde_json::Value,
    latency_ms: u64,
    usage: Option<ProviderUsage>,
    api_key: &str,
) -> Result<DecisionResult, ProviderError> {
    // Allow shorthand bare float for `noul`, or standard structured answer object.
    if primitive == WirePrimitive::Noul {
        if let Some(p) = answer_val.as_f64() {
            if !p.is_finite() || !(0.0..=1.0).contains(&p) {
                return Err(ProviderError::invalid_output(
                    "noul probability must be finite in [0.0, 1.0]",
                ));
            }
            let mut probs = BTreeMap::new();
            probs.insert("true".to_owned(), p);
            probs.insert("false".to_owned(), 1.0 - p);
            return Ok(DecisionResult {
                provider: provider_id.to_owned(),
                model: model_id.to_owned(),
                decision_type: DecisionType::Binary,
                value: serde_json::json!(p >= 0.5),
                probabilities: probs,
                raw_confidence: p.max(1.0 - p),
                evidence_refs: Vec::new(),
                risk: RiskLevel::Low,
                latency_ms,
                reasoning_summary: None,
                validation_errors: Vec::new(),
                usage,
            });
        }
    }

    let parsed: WireAnswerObject = serde_json::from_value(answer_val.clone()).map_err(|e| {
        ProviderError::invalid_output(scrub_provider_msg(
            &format!("malformed decision answer object: {e}"),
            api_key,
        ))
    })?;

    if let Some(conf) = parsed.confidence {
        if !conf.is_finite() || !(0.0..=1.0).contains(&conf) {
            return Err(ProviderError::invalid_output(
                "confidence must be finite in [0.0, 1.0]",
            ));
        }
    }

    let probs = parsed.probabilities.unwrap_or_default();
    validate_probs(&probs)?;

    match primitive {
        WirePrimitive::Noul => {
            let p = parsed.noul.ok_or_else(|| {
                ProviderError::invalid_output("missing `noul` probability in decision answer")
            })?;
            if !p.is_finite() || !(0.0..=1.0).contains(&p) {
                return Err(ProviderError::invalid_output(
                    "noul probability must be finite in [0.0, 1.0]",
                ));
            }
            let mut out_probs = probs;
            if out_probs.is_empty() {
                out_probs.insert("true".to_owned(), p);
                out_probs.insert("false".to_owned(), 1.0 - p);
            }
            let conf = parsed.confidence.unwrap_or_else(|| p.max(1.0 - p));
            Ok(DecisionResult {
                provider: provider_id.to_owned(),
                model: model_id.to_owned(),
                decision_type: DecisionType::Binary,
                value: serde_json::json!(p >= 0.5),
                probabilities: out_probs,
                raw_confidence: conf,
                evidence_refs: Vec::new(),
                risk: RiskLevel::Low,
                latency_ms,
                reasoning_summary: None,
                validation_errors: Vec::new(),
                usage,
            })
        }
        WirePrimitive::Choice => {
            let chosen = parsed.choice.ok_or_else(|| {
                ProviderError::invalid_output("missing `choice` string in decision answer")
            })?;
            let chosen_prob = probs.get(&chosen).copied();
            let conf = parsed
                .confidence
                .or(chosen_prob)
                .or_else(|| probs.values().copied().reduce(f64::max))
                .unwrap_or(0.0);
            if !conf.is_finite() || !(0.0..=1.0).contains(&conf) {
                return Err(ProviderError::invalid_output("invalid choice confidence"));
            }

            if let Some(act) = request
                .trusted_frame
                .allowed_actions
                .iter()
                .find(|a| a.action_id == chosen)
            {
                let mut args = serde_json::Map::new();
                if let Some(ref target) = act.target_path {
                    args.insert("path".to_owned(), serde_json::json!(target));
                }
                return Ok(DecisionResult {
                    provider: provider_id.to_owned(),
                    model: model_id.to_owned(),
                    decision_type: DecisionType::Action,
                    value: serde_json::json!({
                        "action_id": act.action_id,
                        "args": args,
                    }),
                    probabilities: probs,
                    raw_confidence: conf,
                    evidence_refs: Vec::new(),
                    risk: act.risk,
                    latency_ms,
                    reasoning_summary: None,
                    validation_errors: Vec::new(),
                    usage,
                });
            }

            Ok(DecisionResult {
                provider: provider_id.to_owned(),
                model: model_id.to_owned(),
                decision_type: DecisionType::Choice,
                value: serde_json::json!(chosen),
                probabilities: probs,
                raw_confidence: conf,
                evidence_refs: Vec::new(),
                risk: RiskLevel::Low,
                latency_ms,
                reasoning_summary: None,
                validation_errors: Vec::new(),
                usage,
            })
        }
        WirePrimitive::Score => {
            let raw_score = match parsed.score {
                Some(s) => s,
                None if !probs.is_empty() => {
                    // Probability-weighted fallback when `score` is absent.
                    let mut total_w = 0.0;
                    let mut sum = 0.0;
                    let denom = (probs.len().saturating_sub(1)).max(1) as f64;
                    for (idx_key, p) in &probs {
                        if let Ok(idx) = idx_key.parse::<f64>() {
                            sum += (idx / denom).clamp(0.0, 1.0) * p;
                            total_w += p;
                        }
                    }
                    if total_w > 0.0 {
                        sum / total_w
                    } else {
                        return Err(ProviderError::invalid_output(
                            "missing `score` value in decision answer",
                        ));
                    }
                }
                None => {
                    return Err(ProviderError::invalid_output(
                        "missing `score` value in decision answer",
                    ));
                }
            };
            if !raw_score.is_finite() {
                return Err(ProviderError::invalid_output("score must be finite"));
            }
            // Normalize integer rubric indices (e.g. 0..=2 for 3 criteria) into [0.0, 1.0]
            // when > 1.0 and within rubric size, or reject clearly out-of-range scores.
            let norm_score = if (0.0..=1.0).contains(&raw_score) {
                raw_score
            } else if raw_score > 1.0 && raw_score <= 2.0 && raw_score.fract() == 0.0 {
                raw_score / 2.0
            } else {
                return Err(ProviderError::invalid_output(format!(
                    "score {raw_score} out of valid [0.0, 1.0] range"
                )));
            };
            let conf = parsed
                .confidence
                .or_else(|| probs.values().copied().reduce(f64::max))
                .unwrap_or(norm_score.max(1.0 - norm_score));
            let _ = parsed.legend;
            Ok(DecisionResult {
                provider: provider_id.to_owned(),
                model: model_id.to_owned(),
                decision_type: DecisionType::Score,
                value: serde_json::json!(norm_score),
                probabilities: probs,
                raw_confidence: conf,
                evidence_refs: Vec::new(),
                risk: RiskLevel::Low,
                latency_ms,
                reasoning_summary: None,
                validation_errors: Vec::new(),
                usage,
            })
        }
    }
}

fn map_http_status_error(
    provider_label: &str,
    status: reqwest::StatusCode,
    body: &str,
    api_key: &str,
) -> ProviderError {
    let scrubbed = scrub_provider_msg(body, api_key);
    let snippet: String = scrubbed.chars().take(240).collect();
    match status.as_u16() {
        400 | 413 | 415 | 422 => ProviderError::invalid_output(format!(
            "{provider_label} rejected request (HTTP {status}): {snippet}"
        )),
        401 | 403 => ProviderError::unavailable(format!(
            "{provider_label} authentication failed (HTTP {status})"
        )),
        429 => ProviderError::unavailable(format!(
            "{provider_label} rate-limited (HTTP 429): {snippet}"
        )),
        _ if status.is_server_error() => ProviderError::unavailable(format!(
            "{provider_label} server error (HTTP {status}): {snippet}"
        )),
        _ => ProviderError::transport(format!(
            "{provider_label} unexpected HTTP {status}: {snippet}"
        )),
    }
}

fn select_first_answer(answers: &serde_json::Value) -> Result<&serde_json::Value, ProviderError> {
    let obj = answers
        .as_object()
        .ok_or_else(|| ProviderError::invalid_output("missing `answers` object in response"))?;
    obj.get("decision")
        .or_else(|| obj.values().next())
        .ok_or_else(|| ProviderError::invalid_output("`answers` object is empty"))
}

// ---------------------------------------------------------------------------
// 1. TypeSafe Jev Decision Provider
// ---------------------------------------------------------------------------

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

#[derive(Deserialize)]
struct JevUsageJson {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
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
            &self.id, model, request, primitive, answer_val, latency_ms, usage, key,
        )
    }
}

// ---------------------------------------------------------------------------
// 2. Google Gemini Decisions API Provider
// ---------------------------------------------------------------------------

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
    #[serde(default)]
    #[allow(dead_code)]
    input_tokens_by_modality: Option<serde_json::Value>,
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
            &self.id, model, request, primitive, answer_val, latency_ms, usage, key,
        )
    }
}

// ---------------------------------------------------------------------------
// 3. Custom Decision Provider Seam (Cloud, strict structured-decision JSON)
// ---------------------------------------------------------------------------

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
            &self.id, model, request, primitive, answer_val, latency_ms, usage, key,
        )
    }
}

// ---------------------------------------------------------------------------
// 4. Resumable HTTP Laya Downloader (`reqwest` rustls)
// ---------------------------------------------------------------------------

pub struct ReqwestLayaDownloader {
    http: reqwest::Client,
}

impl Default for ReqwestLayaDownloader {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestLayaDownloader {
    pub fn new() -> Self {
        Self {
            http: build_http_client(),
        }
    }
}

#[async_trait::async_trait]
impl LayaDownloader for ReqwestLayaDownloader {
    async fn download_to_staging(
        &self,
        url: &str,
        staging_part_path: &Path,
        cancel: &DecisionCancelToken,
    ) -> Result<PathBuf, LayaError> {
        if cancel.is_cancelled() {
            return Err(LayaError::Cancelled);
        }
        let parsed =
            validate_decision_endpoint_url(url).map_err(|e| LayaError::download(e.to_string()))?;

        if let Some(parent) = staging_part_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| LayaError::io(format!("create staging parent: {e}")))?;
        }

        let existing_len = tokio::fs::metadata(staging_part_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);

        let mut req = self.http.get(parsed);
        if existing_len > 0 {
            req = req.header("Range", format!("bytes={existing_len}-"));
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(LayaError::Cancelled),
            res = req.send() => res.map_err(|e| LayaError::download(e.to_string()))?,
        };
        let status = resp.status();
        let append = status == reqwest::StatusCode::PARTIAL_CONTENT;
        if !status.is_success() && !append {
            return Err(LayaError::download(format!(
                "Laya download failed with HTTP {status}"
            )));
        }

        let mut file = if append {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(staging_part_path)
                .await
                .map_err(|e| LayaError::io(format!("open staging part for resume: {e}")))?
        } else {
            tokio::fs::File::create(staging_part_path)
                .await
                .map_err(|e| LayaError::io(format!("create staging part: {e}")))?
        };

        let mut stream = resp.bytes_stream();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(LayaError::Cancelled),
                next = stream.next() => match next {
                    Some(Ok(bytes)) => bytes,
                    Some(Err(e)) => return Err(LayaError::download(e.to_string())),
                    None => break,
                }
            };
            file.write_all(&chunk)
                .await
                .map_err(|e| LayaError::io(format!("write staging part: {e}")))?;
        }
        file.flush()
            .await
            .map_err(|e| LayaError::io(format!("flush staging part: {e}")))?;

        Ok(staging_part_path.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skarn_decision::{
        ActionClass, ActionDescriptor, CalibrationTable, DecisionOption, DecisionOrchestrator,
        DecisionPhase, EvidenceItem, EvidenceSourceKind, ExecutionTier, FilesystemWorkspaceReader,
        PermissionMode, ScopedPolicyStore, SnapshotCapturer, TrustedFrame, WorkspaceSnapshot,
    };
    use std::sync::Arc;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sample_noul_request(local_only: bool) -> DecisionRequest {
        DecisionRequest {
            request_id: "req-noul".to_owned(),
            task_type: "decision.noul".to_owned(),
            snapshot: WorkspaceSnapshot {
                snapshot_id: "snap-1".to_owned(),
                workspace_root: ".".to_owned(),
                git_head: None,
                document_versions: BTreeMap::new(),
                workspace_trusted: true,
                trust_epoch: 1,
                local_only,
                captured_at_ms: 1000,
            },
            trusted_frame: TrustedFrame {
                question: "Is this read-only action safe?".to_owned(),
                options: Vec::new(),
                allowed_actions: Vec::new(),
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: vec![EvidenceItem::new(
                "ev-1",
                EvidenceSourceKind::File,
                "src/main.rs:1",
                EvidenceTrust::UntrustedWorkspace,
                "fn main() {}",
            )],
            deadline_ms: 4000,
        }
    }

    fn sample_choice_request(local_only: bool) -> DecisionRequest {
        let mut req = sample_noul_request(local_only);
        req.task_type = "decision.choice".to_owned();
        req.trusted_frame.options = vec![
            DecisionOption {
                id: "opt_inspect".to_owned(),
                label: "Inspect module".to_owned(),
                action_id: None,
            },
            DecisionOption {
                id: "opt_defer".to_owned(),
                label: "Defer".to_owned(),
                action_id: None,
            },
        ];
        req
    }

    fn sample_score_request(local_only: bool) -> DecisionRequest {
        let mut req = sample_noul_request(local_only);
        req.task_type = "decision.score".to_owned();
        req
    }

    #[tokio::test]
    async fn jev_wire_contract_noul_choice_score_errors_and_secret_hygiene() {
        let server = MockServer::start().await;
        let secret_key = "jev-secret-token-xyz-9999";

        // 1. Noul 200
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .and(header(
                "authorization",
                format!("Bearer {secret_key}").as_str(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": { "decision": { "noul": 0.91, "confidence": 0.91 } },
                "usage": { "input_tokens": 120, "output_tokens": 8 }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let provider = JevDecisionProvider::new(JevConfig {
            base_url: server.uri(),
            model: "jev-latest".to_owned(),
            api_key: secret_key.to_owned(),
        });
        assert!(format!("{provider:?}").contains("[REDACTED]"));
        assert!(!format!("{provider:?}").contains(secret_key));

        let cancel = DecisionCancelToken::new();
        let noul = provider
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect("jev noul");
        assert_eq!(noul.decision_type, DecisionType::Binary);
        assert_eq!(noul.value, serde_json::json!(true));
        assert_eq!(noul.usage.unwrap().input_tokens, 120);

        // 2. Choice 200
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": {
                    "decision": {
                        "choice": "opt_inspect",
                        "probabilities": { "opt_inspect": 0.88, "opt_defer": 0.12 }
                    }
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let choice = provider
            .decide(&sample_choice_request(false), &cancel)
            .await
            .expect("jev choice");
        assert_eq!(choice.decision_type, DecisionType::Choice);
        assert_eq!(choice.value, serde_json::json!("opt_inspect"));

        // 3. Score 200 (with absent legend)
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": {
                    "decision": {
                        "score": 0.84,
                        "probabilities": { "0": 0.05, "1": 0.11, "2": 0.84 }
                    }
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let score = provider
            .decide(&sample_score_request(false), &cancel)
            .await
            .expect("jev score");
        assert_eq!(score.decision_type, DecisionType::Score);

        // 4. Out-of-range probability rejected
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": { "decision": { "noul": 1.42 } }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let bad_range = provider
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect_err("out of range rejected");
        assert!(matches!(bad_range, ProviderError::InvalidOutput(_)));

        // 5. Malformed JSON rejected
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{not-json"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let bad_json = provider
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect_err("malformed json rejected");
        assert!(matches!(bad_json, ProviderError::InvalidOutput(_)));

        // 6. Status codes 400 / 401 / 422 / 429 / 529 + secret scrubbing
        for code in [400u16, 401, 422, 429, 529] {
            Mock::given(method("POST"))
                .and(path("/v1/systemone"))
                .respond_with(ResponseTemplate::new(code).set_body_string(format!(
                    "error echoing Authorization: Bearer {secret_key} and {secret_key}"
                )))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            let err = provider
                .decide(&sample_noul_request(false), &cancel)
                .await
                .expect_err("http error must fail");
            let msg = err.to_string();
            assert!(
                !msg.contains(secret_key),
                "secret leaked in {code} error: {msg}"
            );
            assert!(
                !msg.contains("Bearer jev-"),
                "bearer leaked in {code} error: {msg}"
            );
        }

        // 7. Cancellation
        let slow_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(Duration::from_secs(5))
                    .set_body_json(
                        serde_json::json!({ "answers": { "decision": { "noul": 0.9 } } }),
                    ),
            )
            .mount(&slow_server)
            .await;
        let slow_provider = JevDecisionProvider::new(JevConfig {
            base_url: slow_server.uri(),
            model: "jev-latest".to_owned(),
            api_key: secret_key.to_owned(),
        });
        let cancel_tok = DecisionCancelToken::new();
        let tok_clone = cancel_tok.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            tok_clone.cancel();
        });
        let cancel_err = slow_provider
            .decide(&sample_noul_request(false), &cancel_tok)
            .await
            .expect_err("cancel must abort");
        assert_eq!(cancel_err, ProviderError::Cancelled);
    }

    #[tokio::test]
    async fn gemini_wire_contract_cost_free_tier_guard_and_secret_hygiene() {
        let server = MockServer::start().await;
        let api_key = "AIzaSyGeminiDecisionSecretKey123456";

        // 1. Free tier unacknowledged -> MUST refuse with 0 HTTP calls
        Mock::given(method("POST"))
            .and(path("/v1beta/decisions"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;

        let unacked = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            base_url: server.uri(),
            model: "gemini-decision-1".to_owned(),
            api_key: api_key.to_owned(),
            tier_mode: GeminiTierMode::Free,
            free_tier_acknowledged: false,
        });
        let cancel = DecisionCancelToken::new();
        let guard_err = unacked
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect_err("unacknowledged free tier must refuse");
        assert!(matches!(guard_err, ProviderError::Unavailable(_)));
        assert!(!guard_err.to_string().contains(api_key));

        // 2. Paid tier with x-goog-api-key + $0.10/1M input cost & 0 output tokens
        let paid_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/decisions"))
            .and(header("x-goog-api-key", api_key))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": {
                    "decision": {
                        "noul": 0.94,
                        "confidence": 0.94
                    }
                },
                "usage": {
                    "total_tokens": 1000000,
                    "total_input_tokens": 1000000,
                    "total_output_tokens": 0
                }
            })))
            .up_to_n_times(1)
            .mount(&paid_server)
            .await;

        let paid = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            base_url: paid_server.uri(),
            model: "gemini-decision-1".to_owned(),
            api_key: api_key.to_owned(),
            tier_mode: GeminiTierMode::Paid,
            free_tier_acknowledged: false,
        });
        assert!(format!("{paid:?}").contains("[REDACTED]"));
        assert!(!format!("{paid:?}").contains(api_key));

        let res = paid
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect("paid gemini decision");
        let usage = res.usage.expect("usage present");
        assert_eq!(usage.input_tokens, 1_000_000);
        assert_eq!(usage.output_tokens, 0);
        assert!((usage.estimated_cost_usd - 0.10).abs() < 1e-9);

        // 3. Error scrubbing on x-goog-api-key & AIza*
        Mock::given(method("POST"))
            .and(path("/v1beta/decisions"))
            .respond_with(
                ResponseTemplate::new(401)
                    .set_body_string(format!("invalid x-goog-api-key: {api_key}")),
            )
            .up_to_n_times(1)
            .mount(&paid_server)
            .await;
        let auth_err = paid
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect_err("401 fails");
        assert!(!auth_err.to_string().contains(api_key));
        assert!(!auth_err.to_string().contains("AIzaSy"));
    }

    #[tokio::test]
    async fn custom_endpoint_rejects_non_https_remote_and_chat_completions() {
        let cancel = DecisionCancelToken::new();
        let req = sample_noul_request(false);

        let insecure = CustomDecisionProvider::new(CustomDecisionConfig {
            endpoint_url: "http://remote.example.com/decisions".to_owned(),
            model_id: "custom-dec-1".to_owned(),
            auth_header_mode: CustomAuthHeaderMode::Bearer,
            api_key: "secret-12345".to_owned(),
        });
        let err = insecure
            .decide(&req, &cancel)
            .await
            .expect_err("must reject remote http");
        assert!(matches!(err, ProviderError::Unavailable(_)));

        let chat_url = CustomDecisionProvider::new(CustomDecisionConfig {
            endpoint_url: "https://remote.example.com/v1/chat/completions".to_owned(),
            model_id: "gpt-4o".to_owned(),
            auth_header_mode: CustomAuthHeaderMode::Bearer,
            api_key: "secret-12345".to_owned(),
        });
        let err2 = chat_url
            .decide(&req, &cancel)
            .await
            .expect_err("must reject chat/completions");
        assert!(matches!(err2, ProviderError::Unavailable(_)));
    }

    #[tokio::test]
    async fn local_only_emits_zero_http_requests_even_with_all_cloud_keys_configured() {
        let jev_server = MockServer::start().await;
        let gemini_server = MockServer::start().await;
        let custom_server = MockServer::start().await;

        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&jev_server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&gemini_server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&custom_server)
            .await;

        let jev = Arc::new(JevDecisionProvider::new(JevConfig {
            base_url: jev_server.uri(),
            model: "jev-latest".to_owned(),
            api_key: "jev-key-1234".to_owned(),
        }));
        let gemini = Arc::new(GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            base_url: gemini_server.uri(),
            model: "gemini-decision-1".to_owned(),
            api_key: "AIzaSyTestLocalOnly12345".to_owned(),
            tier_mode: GeminiTierMode::Paid,
            free_tier_acknowledged: true,
        }));
        let custom = Arc::new(CustomDecisionProvider::new(CustomDecisionConfig {
            endpoint_url: format!("{}/decide", custom_server.uri()),
            model_id: "custom-1".to_owned(),
            auth_header_mode: CustomAuthHeaderMode::XApiKey,
            api_key: "custom-key-1234".to_owned(),
        }));

        let dir = std::env::temp_dir().join(format!("skarn-dp-local-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).expect("mkdir");
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").expect("seed");
        let reader = FilesystemWorkspaceReader::new(&dir, true, true);
        let snap = SnapshotCapturer::capture(&reader, &["src/main.rs"], 1000).expect("snap");
        assert!(snap.local_only);

        let req = DecisionRequest {
            request_id: "req-local-only".to_owned(),
            task_type: "tier2.select_action".to_owned(),
            snapshot: snap,
            trusted_frame: TrustedFrame {
                question: "Select action".to_owned(),
                options: Vec::new(),
                allowed_actions: vec![ActionDescriptor {
                    action_id: "read_file".to_owned(),
                    action_class: ActionClass::ReadInspect,
                    risk: RiskLevel::Low,
                    target_path: Some("src/main.rs".to_owned()),
                }],
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: Vec::new(),
            deadline_ms: 4000,
        };

        let orch =
            DecisionOrchestrator::new(CalibrationTable::default(), vec![jev, gemini, custom])
                .with_provider_order(vec!["jev".into(), "gemini".into(), "custom".into()]);
        let store = ScopedPolicyStore::new();
        let cancel = DecisionCancelToken::new();

        let outcome = orch
            .evaluate(&req, &reader, &store, None, None, &cancel)
            .await;
        assert_eq!(outcome.phase, DecisionPhase::Escalated);
        assert_eq!(
            outcome.explanation.selected_tier,
            ExecutionTier::Tier3GeneralLlm
        );
        assert!(outcome.explanation.privacy_blocked_cloud);
        assert_eq!(outcome.explanation.reason_code, "blocked_by_local_only");
    }
}
