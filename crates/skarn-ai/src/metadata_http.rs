//! Read-only, unauthenticated, bounded HTTPS metadata GET helper.
//!
//! Kept separate from [`crate::updates`] so Skarn's own app updater kill-switch
//! (`UPDATES_ENABLED = false`) remains completely untouched. Reuses the
//! workspace's existing `reqwest` (rustls-tls) dependency so zero new Cargo
//! dependencies are required.

use std::time::Duration;

use futures_util::StreamExt;
use skarn_core::SkarnError;

/// Maximum redirects permitted for a single metadata lookup.
const MAX_REDIRECTS: usize = 3;

/// Return `true` only for literal loopback IP hosts (`127.0.0.1` or `::1`).
fn is_literal_loopback_host(host: &str) -> bool {
    let norm = host.trim().trim_start_matches('[').trim_end_matches(']');
    norm == "127.0.0.1" || norm == "::1"
}

fn validate_metadata_url(url: &reqwest::Url, allow_loopback_http: bool) -> Result<(), SkarnError> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err(SkarnError::Net(
            "metadata URL must not include embedded credentials".into(),
        ));
    }
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| SkarnError::Net("metadata URL must include a host".into()))?;
    match url.scheme() {
        "https" => Ok(()),
        "http" if allow_loopback_http && is_literal_loopback_host(host) => Ok(()),
        "http" => Err(SkarnError::Net(format!(
            "insecure http:// metadata endpoint `{host}` rejected; https:// is required"
        ))),
        other => Err(SkarnError::Net(format!(
            "unsupported metadata URL scheme `{other}`; https:// is required"
        ))),
    }
}

/// Perform a read-only, unauthenticated GET request with a strict timeout and
/// strict streaming byte cap (`max_bytes`).
///
/// Security invariants:
/// - Zero auth headers and zero cookie store.
/// - Enforces `https://` on the initial URL and every redirect target (allowing
///   literal loopback `http://127.0.0.1` / `http://[::1]` only when
///   `allow_loopback_http` is `true` for offline tests).
/// - Aborts immediately if `Content-Length` or streamed bytes exceed `max_bytes`.
pub async fn fetch_bounded_metadata_text(
    url: &str,
    timeout: Duration,
    max_bytes: usize,
    allow_loopback_http: bool,
) -> Result<String, SkarnError> {
    let parsed = reqwest::Url::parse(url.trim())
        .map_err(|err| SkarnError::Net(format!("invalid metadata URL: {err}")))?;
    validate_metadata_url(&parsed, allow_loopback_http)?;

    let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("metadata lookup exceeded redirect limit");
        }
        if let Err(err) = validate_metadata_url(attempt.url(), allow_loopback_http) {
            return attempt.error(err.to_string());
        }
        attempt.follow()
    });

    let client = reqwest::Client::builder()
        .connect_timeout(timeout)
        .timeout(timeout)
        .redirect(redirect_policy)
        // GitHub Releases API rejects requests without a User-Agent header.
        .user_agent(concat!("skarn/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| SkarnError::Net(format!("could not build metadata HTTP client: {err}")))?;

    let response = client
        .get(parsed)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/plain;q=0.9",
        )
        .send()
        .await
        .map_err(|err| SkarnError::Net(format!("metadata request failed: {err}")))?;

    let status = response.status();
    if !status.is_success() {
        return Err(SkarnError::Net(format!(
            "metadata endpoint returned HTTP {}",
            status.as_u16()
        )));
    }
    if let Some(len) = response.content_length() {
        if len > max_bytes as u64 {
            return Err(SkarnError::Net(format!(
                "metadata response exceeds {max_bytes} bytes"
            )));
        }
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|err| SkarnError::Net(format!("metadata response read failed: {err}")))?;
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(SkarnError::Net(format!(
                "metadata response exceeds {max_bytes} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
    }

    String::from_utf8(body)
        .map_err(|_| SkarnError::Net("metadata response is not valid UTF-8".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_insecure_remote_http_and_embedded_credentials() {
        let err = fetch_bounded_metadata_text(
            "http://example.com/latest",
            Duration::from_secs(2),
            1024,
            true,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("https://"));

        let err_auth = fetch_bounded_metadata_text(
            "https://user:pass@example.com/latest",
            Duration::from_secs(2),
            1024,
            false,
        )
        .await
        .unwrap_err();
        assert!(err_auth.to_string().contains("credentials"));

        let err_loopback_disallowed = fetch_bounded_metadata_text(
            "http://127.0.0.1:1/latest",
            Duration::from_secs(2),
            1024,
            false,
        )
        .await
        .unwrap_err();
        assert!(err_loopback_disallowed.to_string().contains("https://"));
    }

    #[tokio::test]
    async fn enforces_body_byte_cap_and_zero_auth_or_cookies() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/ok"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("1.2.3"))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/big"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("x".repeat(2048)))
            .mount(&server)
            .await;

        let ok = fetch_bounded_metadata_text(
            &format!("{}/ok", server.uri()),
            Duration::from_secs(2),
            1024,
            true,
        )
        .await
        .unwrap();
        assert_eq!(ok, "1.2.3");

        let received = server.received_requests().await.unwrap();
        assert_eq!(received.len(), 1);
        assert!(received[0].headers.get("authorization").is_none());
        assert!(received[0].headers.get("cookie").is_none());

        let too_big = fetch_bounded_metadata_text(
            &format!("{}/big", server.uri()),
            Duration::from_secs(2),
            1024,
            true,
        )
        .await
        .unwrap_err();
        assert!(too_big.to_string().contains("exceeds 1024 bytes"));
    }
}
