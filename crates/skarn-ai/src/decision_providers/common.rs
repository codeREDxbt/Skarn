//! Shared validation, wire-payload formatting, probability checks, and HTTP helpers.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use skarn_decision::{
    scrub_secrets_with_keys, DecisionRequest, DecisionResult, DecisionType, EvidenceTrust,
    ProviderError, ProviderUsage, RiskLevel,
};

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
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ProviderError::unavailable(
            "endpoint URL must not contain embedded credentials",
        ));
    }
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

pub(super) fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(DEFAULT_REQUEST_TIMEOUT)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub(super) fn scrub_provider_msg(msg: &str, api_key: &str) -> String {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        scrub_secrets_with_keys(msg, &[])
    } else {
        scrub_secrets_with_keys(msg, &[trimmed])
    }
}

pub(super) fn format_untrusted_evidence(request: &DecisionRequest) -> Vec<String> {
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
pub(super) enum WirePrimitive {
    Noul,
    Choice,
    Score,
}

pub(super) fn infer_wire_primitive(request: &DecisionRequest) -> WirePrimitive {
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

pub(super) fn build_questions_payload(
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

pub(super) struct AnswerContext<'a> {
    pub provider_id: &'a str,
    pub model_id: &'a str,
    pub request: &'a DecisionRequest,
    pub primitive: WirePrimitive,
    pub api_key: &'a str,
}

pub(super) fn normalize_answer_into_result(
    ctx: AnswerContext<'_>,
    answer_val: &serde_json::Value,
    latency_ms: u64,
    usage: Option<ProviderUsage>,
) -> Result<DecisionResult, ProviderError> {
    let AnswerContext {
        provider_id,
        model_id,
        request,
        primitive,
        api_key,
    } = ctx;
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

pub(super) fn map_http_status_error(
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

pub(super) fn select_first_answer(
    answers: &serde_json::Value,
) -> Result<&serde_json::Value, ProviderError> {
    let obj = answers
        .as_object()
        .ok_or_else(|| ProviderError::invalid_output("missing `answers` object in response"))?;
    obj.get("decision")
        .or_else(|| obj.values().next())
        .ok_or_else(|| ProviderError::invalid_output("`answers` object is empty"))
}

#[derive(Deserialize)]
pub(super) struct JevUsageJson {
    #[serde(default)]
    pub(super) input_tokens: Option<u64>,
    #[serde(default)]
    pub(super) output_tokens: Option<u64>,
}
