use serde_json::Value;
use skarn_protocol::PlaneAuthState;

use crate::cli_process::{looks_like_auth_error, sanitize_diagnostic_text};

use super::cache::AuthProbeResult;
use super::truncate_utf8_chars;

/// Maximum character length for sanitized ACP probe / login diagnostics.
const MAX_PROBE_DIAGNOSTIC_CHARS: usize = 160;

/// Redact email-like tokens (`local@domain.tld`) so stderr/errors never leak personal addresses.
pub fn redact_emails(input: &str) -> String {
    let bytes = input.as_bytes();
    let is_email_local =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-');
    let is_email_domain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-');

    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            // Walk back over local part already copied into `out`.
            let mut local_start = out.len();
            while local_start > 0 && is_email_local(out.as_bytes()[local_start - 1]) {
                local_start -= 1;
            }
            let local_len = out.len() - local_start;
            // Walk forward over domain part.
            let mut dom_end = i + 1;
            while dom_end < bytes.len() && is_email_domain(bytes[dom_end]) {
                dom_end += 1;
            }
            let domain = &input[i + 1..dom_end];
            let trimmed_domain = domain.trim_end_matches('.');
            let has_tld = trimmed_domain.rsplit_once('.').is_some_and(|(host, tld)| {
                !host.is_empty() && tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
            });
            let preceded_by_scheme_sep =
                local_start >= 3 && &out[local_start - 3..local_start] == "://";
            if local_len > 0 && has_tld && !preceded_by_scheme_sep {
                out.truncate(local_start);
                out.push_str("<email>");
                let trailing_dots = domain.len() - trimmed_domain.len();
                i = dom_end - trailing_dots;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Sanitize and collapse an ACP probe diagnostic to a single safe line (redacts tokens and emails).
pub fn sanitize_probe_diagnostic(raw: &str) -> String {
    sanitize_login_diagnostic(raw, None)
}

/// Sanitize and collapse an OAuth login diagnostic to a single safe line
/// (redacts submitted OAuth codes, tokens, URL userinfo, and emails).
pub fn sanitize_login_diagnostic(raw: &str, submitted_code: Option<&str>) -> String {
    let scrubbed = match submitted_code.map(str::trim).filter(|s| !s.is_empty()) {
        Some(code) => raw.replace(code, "***"),
        None => raw.to_owned(),
    };
    let clean = redact_emails(&sanitize_diagnostic_text(&scrubbed));
    let first_line = clean
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    truncate_utf8_chars(first_line, MAX_PROBE_DIAGNOSTIC_CHARS)
}

/// Extract the sanitized tier name from an ACP `session/new` response
/// (`_meta.antigravity.tier.name`) without any generic fallback label.
pub fn extract_acp_tier_name(result: &Value) -> Option<String> {
    result
        .pointer("/_meta/antigravity/tier/name")
        .and_then(Value::as_str)
        .and_then(sanitize_account_label)
}

/// Extract a safe, non-secret display label from an ACP `session/new` response
/// (`_meta.antigravity.tier.name`), falling back to `"Google OAuth (isolated)"`.
pub fn extract_acp_account_label(result: &Value) -> Option<String> {
    extract_acp_tier_name(result).or_else(|| Some("Google OAuth (isolated)".to_owned()))
}

/// Evaluate `agy login --status` exit code strictly:
/// exit `0` => `Authenticated`, non-zero => `AuthRequired`, spawn/timeout => `Unknown`.
pub fn classify_agy_auth_probe(exit_code: Option<i32>, timed_out: bool) -> PlaneAuthState {
    if timed_out {
        return PlaneAuthState::Unknown;
    }
    match exit_code {
        Some(0) => PlaneAuthState::Authenticated,
        Some(_) => PlaneAuthState::AuthRequired,
        None => PlaneAuthState::Unknown,
    }
}

/// Evaluate `claude auth status` output & exit code.
pub fn classify_claude_auth_probe(
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: &str,
    stderr: &str,
) -> PlaneAuthState {
    if timed_out {
        return PlaneAuthState::Unknown;
    }
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if let Ok(val) = serde_json::from_str::<Value>(stdout.trim()) {
        if let Some(logged_in) = val.get("loggedIn").and_then(Value::as_bool) {
            return if logged_in {
                PlaneAuthState::Authenticated
            } else {
                PlaneAuthState::AuthRequired
            };
        }
    }
    if lower.contains("\"loggedin\":false")
        || lower.contains("\"loggedin\": false")
        || lower.contains("not logged in")
        || lower.contains("not authenticated")
        || lower.contains("please log in")
        || looks_like_auth_error(&combined)
    {
        return PlaneAuthState::AuthRequired;
    }
    match exit_code {
        Some(0) => PlaneAuthState::Authenticated,
        Some(_) => PlaneAuthState::AuthRequired,
        None => PlaneAuthState::Unknown,
    }
}

/// Evaluate `codex login status` output & exit code.
pub fn classify_codex_auth_probe(
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: &str,
    stderr: &str,
) -> PlaneAuthState {
    if timed_out {
        return PlaneAuthState::Unknown;
    }
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if lower.contains("not logged in")
        || lower.contains("logged out")
        || lower.contains("sign in required")
        || looks_like_auth_error(&combined)
    {
        return PlaneAuthState::AuthRequired;
    }
    match exit_code {
        Some(0) => PlaneAuthState::Authenticated,
        Some(_) => PlaneAuthState::AuthRequired,
        None => PlaneAuthState::Unknown,
    }
}

/// Maximum character length for displayed safe `account_label` values.
const MAX_ACCOUNT_LABEL_CHARS: usize = 64;

/// Strictly sanitize a candidate display identity so tokens, API keys (even masked
/// `sk-...` fragments), JWTs, bearer headers, and control characters never appear in UI.
pub fn sanitize_account_label(raw: &str) -> Option<String> {
    let collapsed: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = collapsed
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches('.')
        .trim()
        .to_owned();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    const FORBIDDEN_NEEDLES: &[&str] = &[
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "eyj",
        "ya29.",
        "aiza",
        "bearer ",
        "authorization:",
        "access_token",
        "refresh_token",
        "token=",
        "api_key=",
        "apikey=",
        "secret=",
        "password=",
        "***",
    ];
    if FORBIDDEN_NEEDLES.iter().any(|n| lower.contains(n)) {
        return None;
    }
    Some(truncate_utf8_chars(&trimmed, MAX_ACCOUNT_LABEL_CHARS))
}

fn extract_signed_in_prefix_label(output: &str) -> Option<String> {
    for raw_line in output.lines() {
        let line = raw_line.trim();
        let lower = line.to_ascii_lowercase();
        for prefix in ["signed in as ", "logged in as "] {
            if lower.starts_with(prefix) && line.len() > prefix.len() {
                if let Some(after) = line
                    .chars()
                    .skip(prefix.chars().count())
                    .collect::<String>()
                    .split(" - ")
                    .next()
                {
                    if let Some(clean) = sanitize_account_label(after) {
                        return Some(clean);
                    }
                }
            }
        }
    }
    None
}

/// Extract a safe, non-secret display identity from `agy login --status` output
/// (e.g. `"Signed in as user@example.com (Google OAuth)."`).
pub fn extract_agy_account_label(stdout: &str, stderr: &str) -> Option<String> {
    extract_signed_in_prefix_label(stdout).or_else(|| extract_signed_in_prefix_label(stderr))
}

/// Extract a safe, non-secret display identity from `claude auth status` output
/// (JSON fields `email`, `orgName`, `subscriptionType`, or clean auth method fallback).
pub fn extract_claude_account_label(stdout: &str, stderr: &str) -> Option<String> {
    if let Ok(val) = serde_json::from_str::<Value>(stdout.trim()) {
        if val.get("loggedIn").and_then(Value::as_bool) == Some(false) {
            return None;
        }
        let email = val
            .get("email")
            .or_else(|| val.get("accountEmail"))
            .and_then(Value::as_str)
            .and_then(sanitize_account_label);
        let org = val
            .get("orgName")
            .or_else(|| val.get("organization"))
            .or_else(|| val.get("org"))
            .and_then(Value::as_str)
            .and_then(sanitize_account_label);
        let tier = val
            .get("subscriptionType")
            .or_else(|| val.get("plan"))
            .and_then(Value::as_str)
            .and_then(sanitize_account_label);

        let mut parts: Vec<String> = Vec::new();
        if let Some(e) = email {
            parts.push(e);
        }
        if let Some(o) = org {
            if !parts.iter().any(|p| p.eq_ignore_ascii_case(&o)) {
                parts.push(o);
            }
        }
        if let Some(t) = tier {
            parts.push(t);
        }
        if !parts.is_empty() {
            return sanitize_account_label(&parts.join(" · "));
        }

        if let Some(method) = val.get("authMethod").and_then(Value::as_str) {
            let method_label = match method.trim().to_ascii_lowercase().as_str() {
                "oauth_token" | "oauth" => Some("OAuth".to_owned()),
                "api_key" | "apikey" => Some("API key configured".to_owned()),
                other => sanitize_account_label(other),
            };
            if let Some(label) = method_label {
                let provider = val
                    .get("apiProvider")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("firstParty"))
                    .and_then(sanitize_account_label);
                return match provider {
                    Some(p) => sanitize_account_label(&format!("{label} · {p}")),
                    None => Some(label),
                };
            }
        }
        if val.get("apiKeySource").and_then(Value::as_str).is_some() {
            return Some("API key configured".to_owned());
        }
    }
    extract_signed_in_prefix_label(stdout).or_else(|| extract_signed_in_prefix_label(stderr))
}

/// Extract a safe, non-secret display identity from `codex login status` output.
/// Strictly strips masked key fragments (`API key configured - sk-...` -> `"API key configured"`).
pub fn extract_codex_account_label(stdout: &str, stderr: &str) -> Option<String> {
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if lower.contains("not logged in")
        || lower.contains("logged out")
        || lower.contains("sign in required")
    {
        return None;
    }
    if lower.contains("api key configured")
        || lower.contains("logged in using api key")
        || lower.contains("using an api key")
        || lower.contains("using api key")
    {
        return Some("API key configured".to_owned());
    }
    if let Some(prefixed) = extract_signed_in_prefix_label(&combined) {
        return Some(prefixed);
    }
    if lower.contains("chatgpt") {
        let email = combined
            .split_whitespace()
            .find(|tok| tok.contains('@') && !tok.contains("://"))
            .map(|tok| tok.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '.' | '<' | '>')))
            .and_then(sanitize_account_label);
        return match email {
            Some(e) => sanitize_account_label(&format!("{e} (ChatGPT)")),
            None => Some("ChatGPT".to_owned()),
        };
    }
    None
}

/// Probe Gemini CLI local credential *presence* ONLY (never reads or parses file contents)
/// and return a metadata-only label.
pub fn probe_gemini_local_auth_presence_with_label() -> AuthProbeResult {
    if std::env::var_os("GEMINI_API_KEY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("GOOGLE_API_KEY").is_some_and(|v| !v.is_empty())
    {
        return AuthProbeResult {
            state: PlaneAuthState::Authenticated,
            account_label: Some("API key configured".to_owned()),
        };
    }
    if let Some(home) = dirs_home_dir() {
        if home.join(".gemini").join("oauth_creds.json").is_file() {
            return AuthProbeResult {
                state: PlaneAuthState::Authenticated,
                account_label: Some("Google OAuth".to_owned()),
            };
        }
    }
    AuthProbeResult {
        state: PlaneAuthState::AuthRequired,
        account_label: None,
    }
}

/// Probe Gemini CLI local credential *presence* ONLY (never reads or parses file contents).
pub fn probe_gemini_local_auth_presence() -> PlaneAuthState {
    probe_gemini_local_auth_presence_with_label().state
}

fn dirs_home_dir() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(std::path::PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(std::path::PathBuf::from)
    }
}
