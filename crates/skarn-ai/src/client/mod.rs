//! `SkarnClient` — the HTTP client for the Skarn gateway (ARCHITECTURE.md §6).

mod adaptation;
mod errors;
mod handoff;
mod http;
mod stream;
mod wire;

#[cfg(test)]
mod tests;

pub use errors::{
    classify_failure, extract_http_status, is_auth_failure, is_timeout, safe_provider_label,
    user_message, GatewayFailure, ToolProbeOutcome, TIMEOUT_MARKER,
};
pub use handoff::{
    handoff_boundary_prompt, inject_handoff_boundary_before_last_user,
    normalize_conversation_for_handoff, scrub_non_portable_thinking,
};
pub use wire::{apply_catalog_policy, apply_model_policy, parse_models_from_json};

use std::fmt;
use std::time::Duration;

/// 15s to establish the connection (ARCHITECTURE.md §6.1). A host that
/// cannot answer a TCP/TLS handshake in this window is unreachable, not slow.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 2min read timeout: SSE bodies stream for a long time, but any single read
/// gap longer than this is a dead stream. Deliberately *not* an overall
/// request timeout, so long streams stay alive while data keeps flowing.
const READ_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// Overall deadline for one non-streaming gateway request (models, ghost
/// text, whole-reply chat), retries included. A hung gateway surfaces a typed
/// timeout instead of blocking the caller forever.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
/// Deadline to receive an SSE response's headers. The stream body itself is
/// bounded by [`READ_TIMEOUT`] per read, never by this deadline.
const STREAM_RESPONSE_TIMEOUT: Duration = Duration::from_secs(90);
/// Backoff for transport errors (ARCHITECTURE.md §6.5): 500ms, then 1s.
const NET_RETRY_BASE: Duration = Duration::from_millis(500);
/// Attempts on a transient HTTP status (408/429/5xx): three retries.
const MAX_HTTP_RETRIES: usize = 3;
/// Attempts on a transport error (connect refused, reset, timeout).
const MAX_NET_RETRIES: usize = 2;

/// Client for the Skarn gateway.
///
/// The API key is only ever sent in the `Authorization` header. It never
/// appears in error messages or `Debug` output: error bodies are redacted and
/// the `Debug` impl prints `[REDACTED]`.
pub struct SkarnClient {
    base_url: String,
    api_key: String,
    http: reqwest::Client,
    /// Test seam: the production retry policy with millisecond delays.
    net_retry_delay: Duration,
    http_retry_delay: Duration,
    max_net_retries: usize,
    max_http_retries: usize,
    /// Overall deadline for one non-streaming request (retries included).
    request_timeout: Duration,
    /// Deadline to receive a streaming response's headers.
    stream_response_timeout: Duration,
}

impl fmt::Debug for SkarnClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The API key must never reach logs or panics (RISKS.md §8.3).
        f.debug_struct("SkarnClient")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl SkarnClient {
    /// A client for `base_url` (e.g. `https://api.openai.com/v1`) authenticated
    /// with `api_key`. No settings or keyring access: the caller owns key
    /// retrieval. A trailing `/` on `base_url` is tolerated.
    pub fn new(base_url: &str, api_key: &str) -> Self {
        // `build()` fails only if the TLS backend fails to initialize, which
        // a default client would equally fail on; fall back rather than panic.
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key: api_key.to_owned(),
            http,
            net_retry_delay: NET_RETRY_BASE,
            http_retry_delay: Duration::from_secs(1),
            max_net_retries: MAX_NET_RETRIES,
            max_http_retries: MAX_HTTP_RETRIES,
            request_timeout: REQUEST_TIMEOUT,
            stream_response_timeout: STREAM_RESPONSE_TIMEOUT,
        }
    }
}
