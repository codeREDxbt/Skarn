//! HTTP transport, retry loop, endpoint resolution, model catalog, and redaction.

use std::time::{Duration, Instant};

use skarn_core::SkarnError;

use crate::reasoning::{
    get_cached_ollama_show, ollama_root_url, parse_ollama_show_response, put_cached_ollama_show,
};
use crate::types::{
    scrub_image_data_urls, Model, ModelCategory, SkarnStatus, ToolCapability, ToolSupportStatus,
};

use super::errors::{
    is_tool_capability_error_body, is_transient_status, is_transient_transport, retry_delay,
    safe_provider_label, sleep_within, timeout_error, with_jitter,
};
use super::{apply_catalog_policy, parse_models_from_json, SkarnClient};

/// The reachability ping must answer quickly or it is not useful.
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
/// How long to wait for an error body before giving up on it.
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(10);
/// How much of a gateway error body to surface in the error message.
pub(super) const MAX_ERROR_BODY_CHARS: usize = 512;

impl SkarnClient {
    fn resolved_endpoint_url(&self, suffix: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with(suffix) {
            return base.to_owned();
        }
        const COMPAT_PREFIXES: [&str; 7] = [
            "/v1beta/openai",
            "/v1beta",
            "/openai",
            "/v1",
            "/v2",
            "/v3",
            "/v4",
        ];
        if COMPAT_PREFIXES.iter().any(|prefix| base.ends_with(prefix)) {
            format!("{base}{suffix}")
        } else {
            format!("{base}/v1{suffix}")
        }
    }

    fn models_url(&self) -> String {
        self.resolved_endpoint_url("/models")
    }

    pub(super) fn chat_completions_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/api/chat") {
            return base.to_owned();
        }
        self.resolved_endpoint_url("/chat/completions")
    }

    pub(super) fn apply_provider_headers(
        &self,
        mut req: reqwest::RequestBuilder,
    ) -> reqwest::RequestBuilder {
        let trimmed_key = self.api_key.trim();
        if !trimmed_key.is_empty() {
            req = req.bearer_auth(trimmed_key);
            if host_matches_domain(&self.base_url, "api.anthropic.com") {
                req = req
                    .header("x-api-key", trimmed_key)
                    .header("anthropic-version", "2023-06-01");
            }
        }
        req.header("HTTP-Referer", "https://github.com/codeREDxbt/Skarn")
            .header("X-Title", "Skarn")
            .header("User-Agent", concat!("Skarn/", env!("CARGO_PKG_VERSION")))
    }

    fn is_ollama_endpoint(&self) -> bool {
        url_is_ollama(&self.base_url)
    }

    async fn enrich_ollama_models(&self, models: &mut [Model]) {
        if !self.is_ollama_endpoint() {
            return;
        }
        let root = ollama_root_url(&self.base_url);
        let show_url = format!("{root}/api/show");

        for model in models.iter_mut() {
            let cached = if let Some(entry) = get_cached_ollama_show(&self.base_url, &model.id) {
                Some(entry)
            } else {
                let req_fut = self
                    .http
                    .post(&show_url)
                    .json(&serde_json::json!({ "model": model.id }))
                    .send();
                match tokio::time::timeout(STATUS_TIMEOUT, req_fut).await {
                    Ok(Ok(resp)) if resp.status().is_success() => {
                        match self
                            .read_json::<serde_json::Value>(resp, "ollama show")
                            .await
                        {
                            Ok(val) => {
                                let parsed = parse_ollama_show_response(&model.id, &val);
                                put_cached_ollama_show(&self.base_url, &model.id, parsed.clone());
                                Some(parsed)
                            }
                            Err(_) => None,
                        }
                    }
                    _ => None,
                }
            };

            if let Some(show) = cached {
                if let Some(reasoning) = show.reasoning {
                    model.reasoning_capability = reasoning;
                }
                if let Some(vision) = show.supports_vision {
                    model.supports_vision = vision;
                }
                if show.is_embedding {
                    model.model_category = ModelCategory::Embedding;
                    model.tool_capability = ToolCapability::Unsupported;
                    model.tool_support_status = ToolSupportStatus::Unsupported;
                } else if model.tool_capability == ToolCapability::Unknown {
                    if let Some(supported) = show.supports_tools {
                        model.tool_capability = ToolCapability::from_bool(supported);
                        model.tool_support_status =
                            ToolSupportStatus::from_tool_capability(model.tool_capability);
                    }
                }
            }
        }
    }

    async fn finalize_catalog_models(&self, models: &mut [Model]) {
        for model in models.iter_mut() {
            if model.id.is_empty() && !model.display_name.is_empty() {
                model.id = model.display_name.clone();
            }
            if model.display_name.is_empty() {
                model.display_name = model.id.clone();
            }
        }
        self.enrich_ollama_models(models).await;
        apply_catalog_policy(&self.base_url, models);
    }

    /// `GET {base_url}/v1/models` — the model catalog, bearer-authenticated.
    pub async fn list_models(&self) -> Result<Vec<Model>, SkarnError> {
        let url = self.models_url();
        let http = self.http.clone();

        let response_res = self
            .send_with_retry("model catalog", None, self.request_timeout, || {
                self.apply_provider_headers(http.get(&url))
            })
            .await;

        let text = match response_res {
            Ok(resp) => self.read_text(resp, "model catalog").await?,
            Err(err) => {
                // If standard /v1/models failed, check if this is an Ollama host and try /api/tags
                if self.is_ollama_endpoint() {
                    let tags_url = format!("{}/api/tags", ollama_root_url(&self.base_url));
                    if let Ok(resp) = self.bounded_get(&tags_url).await {
                        if resp.status().is_success() {
                            if let Ok(tags_text) = self.read_text(resp, "model catalog").await {
                                let mut models = parse_models_from_json(&tags_text);
                                if !models.is_empty() {
                                    self.finalize_catalog_models(&mut models).await;
                                    return Ok(models);
                                }
                            }
                        }
                    }
                }
                return Err(err);
            }
        };

        if let Err(json_err) = serde_json::from_str::<serde_json::Value>(&text) {
            return Err(SkarnError::Ai(format!(
                "invalid models response: {json_err}"
            )));
        }

        let mut models = parse_models_from_json(&text);
        // Fallback check for Ollama /api/tags if /v1/models gave an empty list
        if models.is_empty() && self.is_ollama_endpoint() {
            let tags_url = format!("{}/api/tags", ollama_root_url(&self.base_url));
            if let Ok(resp) = self.bounded_get(&tags_url).await {
                if resp.status().is_success() {
                    if let Ok(tags_text) = self.read_text(resp, "model catalog").await {
                        models = parse_models_from_json(&tags_text);
                    }
                }
            }
        }

        self.finalize_catalog_models(&mut models).await;
        Ok(models)
    }

    /// A cheap reachability ping (ARCHITECTURE.md §10.6): `HEAD {base_url}`,
    /// no retries, no body. Any HTTP response — even an error status —
    /// means the gateway is reachable; only a transport failure is
    /// "disconnected". The latency rides along for the status bar.
    pub async fn status(&self) -> SkarnStatus {
        let started = Instant::now();
        let ping = self.http.head(&self.base_url).send();
        match tokio::time::timeout(STATUS_TIMEOUT, ping).await {
            Ok(Ok(_)) => SkarnStatus::Connected {
                model: None,
                latency_ms: started.elapsed().as_millis() as u32,
            },
            // A timeout or a transport failure both mean "not reachable right now".
            Ok(Err(_)) | Err(_) => SkarnStatus::Disconnected,
        }
    }

    /// Send a request under the §6.5 retry policy, bounded by `budget`:
    ///
    /// * transport error → up to [`Self::max_net_retries`] retries with
    ///   exponential backoff and jitter;
    /// * 408/429/5xx → up to [`Self::max_http_retries`] retries on the same
    ///   capped backoff;
    /// * 401/403 → no retry, `SkarnError::Auth`;
    /// * any other 4xx → no retry, surface the gateway's message;
    /// * the whole exchange (including backoff sleeps) is bounded by
    ///   `budget`; an overrun is a typed timeout, never a hang.
    ///
    /// `build_request` is re-invoked per attempt because `RequestBuilder`
    /// is not reusable. Retries happen on one logical request, so a user turn
    /// is never duplicated.
    pub(super) async fn send_with_retry(
        &self,
        what: &str,
        model: Option<&str>,
        budget: Duration,
        build_request: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, SkarnError> {
        let mut network_retries = 0;
        let mut http_retries = 0;
        let deadline = tokio::time::Instant::now() + budget;

        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(timeout_error(what, budget));
            }
            let sent = tokio::time::timeout(remaining, build_request().send()).await;
            match sent {
                Err(_) => return Err(timeout_error(what, budget)),
                Ok(Ok(response)) => {
                    let status = response.status();
                    if status.is_success() {
                        return Ok(response);
                    }
                    if status.as_u16() == 401 || status.as_u16() == 403 {
                        let body = self.error_body(response).await;
                        return Err(self.format_http_error(what, model, status, &body));
                    }
                    if is_transient_status(status) {
                        if http_retries < self.max_http_retries {
                            let delay =
                                with_jitter(retry_delay(self.http_retry_delay, http_retries));
                            http_retries += 1;
                            if !sleep_within(deadline, delay).await {
                                return Err(timeout_error(what, budget));
                            }
                            continue;
                        }
                        let body = self.error_body(response).await;
                        return Err(SkarnError::Ai(format!(
                            "gateway unavailable at {} (HTTP {status}){body}",
                            safe_provider_label(&self.base_url)
                        )));
                    }
                    let body = self.error_body(response).await;
                    return Err(self.format_http_error(what, model, status, &body));
                }
                Ok(Err(err)) => {
                    if is_transient_transport(&err) && network_retries < self.max_net_retries {
                        let delay = with_jitter(retry_delay(self.net_retry_delay, network_retries));
                        network_retries += 1;
                        if !sleep_within(deadline, delay).await {
                            return Err(timeout_error(what, budget));
                        }
                        continue;
                    }
                    if err.is_timeout() {
                        return Err(timeout_error(what, budget));
                    }
                    return Err(SkarnError::Net(format!(
                        "cannot reach the AI gateway ({}): request failed",
                        safe_provider_label(&self.base_url)
                    )));
                }
            }
        }
    }

    fn format_http_error(
        &self,
        what: &str,
        model: Option<&str>,
        status: reqwest::StatusCode,
        body: &str,
    ) -> SkarnError {
        let provider = safe_provider_label(&self.base_url);
        let model_part = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| format!(" for model '{m}'"))
            .unwrap_or_default();

        if status.as_u16() == 401 || status.as_u16() == 403 {
            return SkarnError::Auth(format!(
                "key invalid or not authorized at {provider} (HTTP {status}{body})"
            ));
        }

        if status == reqwest::StatusCode::GONE {
            return SkarnError::Ai(format!(
                "gateway rejected request{model_part} at {provider} (HTTP {status}){body}. \
                 This model is retired/end-of-life and cannot be used. \
                 Refresh the model catalog and select an active model instead."
            ));
        }

        if status == reqwest::StatusCode::NOT_FOUND {
            if what == "model catalog" {
                return SkarnError::Ai(format!(
                    "gateway rejected model catalog request at {provider} (HTTP {status}){body}. \
                     Check the provider base URL."
                ));
            }
            return SkarnError::Ai(format!(
                "gateway rejected request{model_part} at {provider} (HTTP {status}){body}. \
                 The selected model or deployment is not available on this provider account at /v1/chat/completions \
                 (the account may lack entitlement/access, or the provider's model/function mapping may be stale). \
                 Refresh the model catalog, verify model entitlement/account access, and choose a chat-capable model confirmed available for this account."
            ));
        }

        if (status == reqwest::StatusCode::BAD_REQUEST
            || status == reqwest::StatusCode::UNPROCESSABLE_ENTITY)
            && is_tool_capability_error_body(body)
        {
            return SkarnError::Ai(format!(
                "gateway rejected request{model_part} at {provider} (HTTP {status}){body}. \
                 Tool calling is not supported by this model or provider endpoint. \
                 Choose a tool-capable model for agent turns, or use plain chat."
            ));
        }

        SkarnError::Ai(format!(
            "gateway rejected request{model_part} at {provider} (HTTP {status}){body}"
        ))
    }

    /// One bounded GET, used by the Ollama fallback probes. No retries: a
    /// fallback that hangs would defeat the timeout it exists beside.
    async fn bounded_get(&self, url: &str) -> Result<reqwest::Response, SkarnError> {
        match tokio::time::timeout(STATUS_TIMEOUT, self.http.get(url).send()).await {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(_)) => Err(SkarnError::Net(
                "cannot reach the AI gateway: fallback request failed".into(),
            )),
            Err(_) => Err(timeout_error("model catalog", STATUS_TIMEOUT)),
        }
    }

    /// Read a response body as bytes capped at `max_bytes` under the error-body deadline.
    async fn read_body_bounded(
        mut response: reqwest::Response,
        max_bytes: usize,
        what: &str,
    ) -> Result<Vec<u8>, SkarnError> {
        let fut = async {
            let mut buf = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|err| SkarnError::Ai(format!("invalid {what} response: {err}")))?
            {
                if buf.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(SkarnError::Ai(format!(
                        "{what} response exceeded {max_bytes} byte limit"
                    )));
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(buf)
        };
        match tokio::time::timeout(ERROR_BODY_TIMEOUT, fut).await {
            Ok(res) => res,
            Err(_) => Err(timeout_error(what, ERROR_BODY_TIMEOUT)),
        }
    }

    /// Read a response body as text under the error-body deadline (capped at 16 MiB).
    async fn read_text(
        &self,
        response: reqwest::Response,
        what: &str,
    ) -> Result<String, SkarnError> {
        const MAX_TEXT_BODY_BYTES: usize = 16 * 1024 * 1024;
        let bytes = Self::read_body_bounded(response, MAX_TEXT_BODY_BYTES, what).await?;
        String::from_utf8(bytes)
            .map_err(|err| SkarnError::Ai(format!("invalid {what} response UTF-8: {err}")))
    }

    /// Parse a JSON response body under the error-body deadline (capped at 16 MiB).
    pub(super) async fn read_json<T: serde::de::DeserializeOwned>(
        &self,
        response: reqwest::Response,
        what: &str,
    ) -> Result<T, SkarnError> {
        let text = self.read_text(response, what).await?;
        serde_json::from_str(&text)
            .map_err(|err| SkarnError::Ai(format!("invalid {what} response: {err}")))
    }

    /// Read a (bounded, redacted) error body for inclusion in an error
    /// message. The gateway's own words are surfaced, never paraphrased
    /// (RISKS.md §8) — but the API key is scrubbed if a proxy echoes it back.
    async fn error_body(&self, mut response: reqwest::Response) -> String {
        const MAX_RAW_ERROR_BYTES: usize = 64 * 1024;
        let raw = tokio::time::timeout(ERROR_BODY_TIMEOUT, async {
            let mut buf = Vec::new();
            while let Ok(Some(chunk)) = response.chunk().await {
                if buf.len() >= MAX_RAW_ERROR_BYTES {
                    break;
                }
                let room = MAX_RAW_ERROR_BYTES - buf.len();
                buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
            }
            buf
        })
        .await;
        let Ok(bytes) = raw else {
            // A slow or unreadable error body must not turn a clear failure
            // into a hang; the status code still identifies it.
            return String::new();
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim();
        if text.is_empty() {
            return String::new();
        }
        let truncated: String = text.chars().take(MAX_ERROR_BODY_CHARS).collect();
        format!(": {}", self.redact(&truncated))
    }

    /// Replace any occurrence of the API key in `text` with `[REDACTED]` and
    /// strip raw base64 image payloads.
    pub(super) fn redact(&self, text: &str) -> String {
        let scrubbed_images = scrub_image_data_urls(text);
        let key = self.api_key.trim();
        if key.is_empty() {
            scrubbed_images
        } else {
            scrubbed_images.replace(key, "[REDACTED]")
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    let norm = host.trim_matches(|c| c == '[' || c == ']');
    norm.eq_ignore_ascii_case("localhost") || norm == "127.0.0.1" || norm == "::1"
}

fn host_matches_domain(base_url: &str, domain: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == domain || lower.ends_with(&format!(".{domain}")) {
        return true;
    }
    if is_loopback_host(&lower) {
        if let Some(first_seg) = url.path().trim_start_matches('/').split('/').next() {
            let seg = first_seg.to_ascii_lowercase();
            return seg == domain || seg.ends_with(&format!(".{domain}"));
        }
    }
    false
}

fn url_is_ollama(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url.trim()) else {
        return false;
    };
    if url.port() == Some(11434) {
        return true;
    }
    url.host_str().is_some_and(|host| {
        let lower = host.trim_end_matches('.').to_ascii_lowercase();
        if lower == "ollama"
            || lower.starts_with("ollama.")
            || lower.ends_with(".ollama.com")
            || lower == "ollama.com"
        {
            return true;
        }
        if is_loopback_host(&lower) {
            let path = url.path().to_ascii_lowercase();
            return path == "/ollama" || path.starts_with("/ollama/");
        }
        false
    })
}
