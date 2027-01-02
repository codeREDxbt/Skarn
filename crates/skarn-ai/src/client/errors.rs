//! Gateway error classification, retry backoff, and timeout helpers.

use std::time::Duration;

use skarn_core::SkarnError;

/// Maximum jitter added on top of a backoff delay (percent of the delay).
pub(super) const RETRY_JITTER_PERCENT: u64 = 25;
/// Hard cap for any single backoff sleep (§6.5's 8s ceiling).
pub(super) const MAX_RETRY_DELAY: Duration = Duration::from_secs(8);
/// Prefix of every timeout message carried by [`SkarnError::Net`]. The
/// shared error type has no timeout variant, so this marker is the typed
/// contract: [`classify_failure`] and [`is_timeout`] key off it.
pub const TIMEOUT_MARKER: &str = "timeout: ";

/// The user-facing class of a gateway failure.
///
/// `skarn-core`'s [`SkarnError`] is a shared contract (it has no timeout
/// variant), so this classification is the typed view the shells map onto
/// protocol error codes. It never inspects secrets: only variants and the
/// bounded, already-redacted message text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayFailure {
    /// The gateway did not answer inside the bounded deadline.
    Timeout,
    /// The key is missing, invalid, or not authorized (401/403).
    Auth,
    /// The host could not be reached (offline, DNS, connection refused).
    Network,
    /// The gateway answered 408/429/5xx even after the retry budget.
    Unavailable,
    /// The model or deployment is retired/end-of-life (HTTP 410) or unavailable.
    ModelUnavailable,
    /// The provider rejected tool calling / function calling (HTTP 400/422).
    ToolUnsupported,
    /// The gateway refused a non-transient request (400/404/422/...).
    Rejected,
    /// The gateway answered with something this client cannot parse.
    InvalidResponse,
}

/// Result of the non-streaming tool-capability runtime probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolProbeOutcome {
    /// The model accepted the probe tool manifest and emitted a tool call.
    Supported,
    /// The provider explicitly rejected tools/function calling for this model.
    Unsupported(String),
    /// Validation failed or was inconclusive (e.g. 404/410 or plain text with no tool call).
    Inconclusive(String),
}

pub(super) fn classify_probe_error(
    err: SkarnError,
    base_url: &str,
    model: &str,
) -> Result<ToolProbeOutcome, SkarnError> {
    if extract_http_status(&err) == Some(404) {
        let model_label = if model.trim().is_empty() {
            "selected model"
        } else {
            model.trim()
        };
        return Ok(ToolProbeOutcome::Inconclusive(format!(
            "Model '{model_label}' is not available for chat/tool completion at {} (HTTP 404).",
            safe_provider_label(base_url)
        )));
    }
    match classify_failure(&err) {
        GatewayFailure::ToolUnsupported => Ok(ToolProbeOutcome::Unsupported(user_message(&err))),
        GatewayFailure::ModelUnavailable | GatewayFailure::Rejected => {
            Ok(ToolProbeOutcome::Inconclusive(user_message(&err)))
        }
        GatewayFailure::Auth
        | GatewayFailure::Network
        | GatewayFailure::Timeout
        | GatewayFailure::Unavailable
        | GatewayFailure::InvalidResponse => Err(err),
    }
}

/// Safe, credential-free provider label derived from a gateway base URL.
pub fn safe_provider_label(base_url: &str) -> String {
    if let Ok(parsed) = reqwest::Url::parse(base_url.trim()) {
        if let Some(host) = parsed.host_str() {
            let host_lower = host.to_ascii_lowercase();
            let host_port = match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            };
            if host_lower.contains("nvidia") {
                return format!("NVIDIA ({host_port})");
            }
            return host_port;
        }
    }
    "gateway".to_owned()
}

pub(super) fn is_tool_capability_error_body(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    let mentions_tools = lower.contains("tool")
        || lower.contains("function calling")
        || lower.contains("function_calling")
        || lower.contains("functions");
    if !mentions_tools {
        return false;
    }
    lower.contains("not support")
        || lower.contains("doesn't support")
        || lower.contains("does not support")
        || lower.contains("unsupported")
        || lower.contains("not allowed")
        || lower.contains("unrecognized")
        || lower.contains("unknown field")
        || lower.contains("invalid parameter")
        || lower.contains("not enabled")
        || lower.contains("cannot use")
}

/// Classify a client failure for error codes and user-facing copy.
pub fn classify_failure(error: &SkarnError) -> GatewayFailure {
    match error {
        SkarnError::Auth(_) => GatewayFailure::Auth,
        SkarnError::Net(message) if message.starts_with(TIMEOUT_MARKER) => GatewayFailure::Timeout,
        SkarnError::Net(_) => GatewayFailure::Network,
        SkarnError::Ai(message) => {
            if message.contains("gateway unavailable") {
                GatewayFailure::Unavailable
            } else if message.contains("(HTTP 410") || message.contains("retired/end-of-life") {
                GatewayFailure::ModelUnavailable
            } else if message.contains("Tool calling is not supported")
                || is_tool_capability_error_body(message)
            {
                GatewayFailure::ToolUnsupported
            } else if message.contains("gateway rejected") {
                GatewayFailure::Rejected
            } else {
                GatewayFailure::InvalidResponse
            }
        }
        _ => GatewayFailure::InvalidResponse,
    }
}

/// Extract an HTTP status code (e.g. `400`, `401`, `403`, `404`) from a
/// formatted client error, when present.
pub fn extract_http_status(error: &SkarnError) -> Option<u16> {
    extract_http_status_str(&error.to_string())
}

pub(super) fn extract_http_status_str(msg: &str) -> Option<u16> {
    let mut rest = msg;
    while let Some(pos) = rest.find("(HTTP ") {
        let after = &rest[pos + "(HTTP ".len()..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() == 3 {
            if let Ok(code) = digits.parse::<u16>() {
                if (100..=599).contains(&code) {
                    return Some(code);
                }
            }
        }
        rest = after;
    }
    None
}

/// True ONLY for genuine authentication/authorization failures (HTTP 401/403).
/// Parameter errors such as HTTP 400 or 422 are never classified as auth failures.
pub fn is_auth_failure(error: &SkarnError) -> bool {
    classify_failure(error) == GatewayFailure::Auth
}

/// True when `error` is the bounded-deadline timeout this client produces.
pub fn is_timeout(error: &SkarnError) -> bool {
    classify_failure(error) == GatewayFailure::Timeout
}

/// A short, user-readable sentence for `error`. Never contains the API key:
/// gateway bodies are redacted before they are stored in the error, and this
/// function only adds fixed copy (or the already-safe error text).
pub fn user_message(error: &SkarnError) -> String {
    match classify_failure(error) {
        GatewayFailure::Timeout => {
            "The AI gateway did not answer in time. Check your connection and try again.".into()
        }
        GatewayFailure::Auth => {
            "The API key was rejected. Check the key in Settings, then try again.".into()
        }
        GatewayFailure::Network => {
            "Cannot reach the AI gateway. Check your internet connection and try again.".into()
        }
        GatewayFailure::Unavailable => {
            "The AI gateway is temporarily unavailable. Try again in a moment.".into()
        }
        GatewayFailure::ModelUnavailable
        | GatewayFailure::ToolUnsupported
        | GatewayFailure::Rejected
        | GatewayFailure::InvalidResponse => error.to_string(),
    }
}

/// The exponential backoff delay for `attempt` (0-based) over `base`, capped
/// at [`MAX_RETRY_DELAY`]. Jitter is applied separately by [`with_jitter`].
pub(super) fn retry_delay(base: Duration, attempt: usize) -> Duration {
    let factor = 1u32.checked_shl(attempt.min(16) as u32).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(MAX_RETRY_DELAY)
}

/// Add up to [`RETRY_JITTER_PERCENT`] jitter so synchronized clients do not
/// retry in lockstep. The spread seed is cheap process time, not a secret.
pub(super) fn with_jitter(delay: Duration) -> Duration {
    let spread_ms = (delay.as_millis() as u64).saturating_mul(RETRY_JITTER_PERCENT) / 100;
    if spread_ms == 0 {
        return delay;
    }
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::from(elapsed.subsec_nanos()))
        .unwrap_or(0);
    delay + Duration::from_millis(seed % spread_ms)
}

/// Format a bounded duration for an error message (`50ms` / `90s`).
fn describe_duration(duration: Duration) -> String {
    if duration < Duration::from_secs(1) {
        format!("{}ms", duration.as_millis())
    } else {
        format!("{}s", duration.as_secs())
    }
}

/// The one timeout error shape: [`SkarnError::Net`] with the typed marker.
pub(super) fn timeout_error(what: &str, budget: Duration) -> SkarnError {
    SkarnError::Net(format!(
        "{TIMEOUT_MARKER}{what} timed out after {}",
        describe_duration(budget)
    ))
}

/// True when a transport error is worth retrying. Builder/decode failures are
/// deterministic and would fail identically on every attempt.
pub(super) fn is_transient_transport(err: &reqwest::Error) -> bool {
    err.is_timeout() || err.is_connect() || err.is_request()
}

/// True for the transient HTTP statuses worth retrying: request timeout,
/// rate limit, and every 5xx. 401/403/400 and the rest of the 4xx range are
/// never retried.
pub(super) fn is_transient_status(status: reqwest::StatusCode) -> bool {
    status.as_u16() == 408 || status.as_u16() == 429 || status.is_server_error()
}

/// Sleep `delay`, but never past `deadline`. Returns `false` when the
/// deadline would be crossed (the caller surfaces a typed timeout).
pub(super) async fn sleep_within(deadline: tokio::time::Instant, delay: Duration) -> bool {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if delay >= remaining {
        return false;
    }
    tokio::time::sleep(delay).await;
    true
}

/// `SkarnError` is not `Clone` (it wraps `io::Error`, which is not either),
/// and `skarn-core` is not ours to change. The stream needs the same error
/// twice — once on the channel, once as the return value — so we duplicate it
/// here, preserving the variant and the message. The `Io` variant is the only
/// lossy one: it re-wraps as a plain message-bearing `io::Error`.
pub(super) fn duplicate_error(err: &SkarnError) -> SkarnError {
    match err {
        SkarnError::Io(_) => SkarnError::Io(std::io::Error::other(err.to_string())),
        SkarnError::Net(message) => SkarnError::Net(message.clone()),
        SkarnError::Lsp(message) => SkarnError::Lsp(message.clone()),
        SkarnError::Git(message) => SkarnError::Git(message.clone()),
        SkarnError::Ai(message) => SkarnError::Ai(message.clone()),
        SkarnError::Auth(message) => SkarnError::Auth(message.clone()),
        SkarnError::Config(message) => SkarnError::Config(message.clone()),
        SkarnError::Other(message) => SkarnError::Other(message.clone()),
    }
}
