//! Lightweight, off-thread local authentication probing and live model
//! discovery for external coding plane CLIs (`Antigravity`, `Claude Agent`,
//! `Codex`, `Gemini CLI`).
//!
//! Security & ToS invariants:
//! - Never reads, scrapes, copies, or proxies `~/.gemini` OAuth tokens or
//!   credential files (for Gemini CLI we only inspect env-var presence and
//!   file existence metadata, never contents).
//! - Runs strictly bounded local CLI probes (`login --status`, `auth status`,
//!   `login status`, `agy models`) with zero LLM token usage and never on the
//!   UI thread.
//! - Never returns `Authenticated` when an auth probe exits non-zero.
//! - Zero hardcoded legacy `Gemini 2.5` or `Claude 4.6` model slugs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use skarn_protocol::{PlaneAuthState, PlaneId, PlaneModelOptionDto};

use crate::cli_process::{looks_like_auth_error, run_bounded_cli_probe};

/// Maximum stdout/stderr bytes captured from auth/model CLI probes (64 KiB).
pub const MAX_DISCOVERY_PROBE_BYTES: usize = 64 * 1024;

/// Default wall-clock timeout for lightweight auth/model probes.
pub const DISCOVERY_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Canonical reasoning/thinking effort suffix tiers recognized in live model slugs.
const EFFORT_SUFFIXES: &[&str] = &["xhigh", "high", "medium", "low", "minimal", "max"];

/// Thread-safe, zero-I/O cache of probed auth state and live discovered models
/// shared between `PlaneUpdater`, `AcpPlane`, and `SkarnRuntime::available_planes`.
#[derive(Default)]
pub struct PlaneDiscoveryCache {
    entries: Mutex<BTreeMap<PlaneId, CachedDiscovery>>,
}

#[derive(Clone, Debug, Default)]
pub struct CachedDiscovery {
    pub auth_state: PlaneAuthState,
    pub models: Vec<PlaneModelOptionDto>,
}

impl PlaneDiscoveryCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, plane_id: &PlaneId) -> Option<CachedDiscovery> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(plane_id)
            .cloned()
    }

    pub fn set_auth_state(&self, plane_id: &PlaneId, auth_state: PlaneAuthState) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(plane_id.clone()).or_default();
        entry.auth_state = auth_state;
        if matches!(
            auth_state,
            PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
        ) {
            entry.models.clear();
        }
    }

    pub fn set_models(&self, plane_id: &PlaneId, models: Vec<PlaneModelOptionDto>) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(plane_id.clone()).or_default();
        if !models.is_empty() {
            entry.models = models;
        }
    }

    pub fn replace(
        &self,
        plane_id: &PlaneId,
        auth_state: PlaneAuthState,
        models: Vec<PlaneModelOptionDto>,
    ) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        map.insert(plane_id.clone(), CachedDiscovery { auth_state, models });
    }

    pub fn clear_missing(&self, installed: &BTreeSet<PlaneId>) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        map.retain(|pid, _| installed.contains(pid));
    }
}

/// Strip ANSI escape sequences (`ESC [ ... letter`) from CLI output.
pub fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
                continue;
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Split a trailing effort tier suffix (`-low`, `-medium`, `-high`, `-xhigh`, `-minimal`, `-max`)
/// from a live model slug such as `gemini-4-hydrogen-high` or `claude-sonnet-5-5-xhigh`.
pub fn split_model_effort_slug(slug: &str) -> (Option<String>, Option<String>) {
    let lower = slug.to_ascii_lowercase();
    for &effort in EFFORT_SUFFIXES {
        let suffix = format!("-{effort}");
        if lower.ends_with(&suffix) && slug.len() > suffix.len() {
            let base = &slug[..slug.len() - suffix.len()];
            if !base.is_empty() && !base.ends_with('-') {
                return (Some(base.to_owned()), Some(effort.to_owned()));
            }
        }
    }
    (None, None)
}

/// Convert a model slug (or base family slug) into a clean human-readable display name.
///
/// Examples:
/// - `gemini-4-hydrogen` -> `Gemini 4 Hydrogen`
/// - `claude-sonnet-5-5` -> `Claude Sonnet 5.5`
/// - `claude-opus-5-5` -> `Claude Opus 5.5`
/// - `gemini-pro-orchestrator` -> `Gemini Pro Orchestrator`
pub fn humanize_model_slug(slug: &str) -> String {
    let trimmed = slug.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = trimmed.split('-').filter(|p| !p.is_empty()).collect();
    let mut out: Vec<String> = Vec::with_capacity(parts.len());
    let mut i = 0;
    while i < parts.len() {
        let part = parts[i];
        let lower = part.to_ascii_lowercase();
        // Join consecutive single/double-digit version tokens like `5`, `5` -> `5.5`.
        if part.bytes().all(|b| b.is_ascii_digit())
            && i + 1 < parts.len()
            && parts[i + 1].bytes().all(|b| b.is_ascii_digit())
            && out.last().is_some_and(|prev| {
                let pl = prev.to_ascii_lowercase();
                pl == "sonnet" || pl == "opus" || pl == "haiku" || pl == "claude" || pl == "gemini"
            })
        {
            out.push(format!("{part}.{}", parts[i + 1]));
            i += 2;
            continue;
        }
        let formatted = match lower.as_str() {
            "gpt" => "GPT".to_owned(),
            "ai" => "AI".to_owned(),
            "xhigh" => "XHigh".to_owned(),
            other => {
                let mut cs = other.chars();
                match cs.next() {
                    Some(first) => {
                        let mut s = first.to_uppercase().to_string();
                        s.push_str(cs.as_str());
                        s
                    }
                    None => String::new(),
                }
            }
        };
        out.push(formatted);
        i += 1;
    }
    out.join(" ")
}

fn is_valid_model_slug_token(token: &str) -> bool {
    if token.len() < 3 || token.len() > 128 {
        return false;
    }
    if token.starts_with('-') || token.ends_with('-') || token.contains('/') {
        return false;
    }
    let lower = token.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "model"
            | "models"
            | "id"
            | "slug"
            | "name"
            | "description"
            | "available"
            | "default"
            | "tier"
            | "effort"
            | "status"
            | "error"
            | "warning"
            | "usage"
            | "none"
    ) {
        return false;
    }
    // Real model slugs contain ASCII alphanumerics, '-', '_', or '.', and either a
    // known family prefix or at least one hyphen with alphanumeric segments.
    let valid_chars = token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_chars {
        return false;
    }
    lower.starts_with("gemini-")
        || lower.starts_with("claude-")
        || lower.starts_with("gpt-")
        || lower.starts_with("o1-")
        || lower.starts_with("o3-")
        || lower.starts_with("o4-")
        || lower.starts_with("codex-")
        || (token.contains('-') && token.bytes().any(|b| b.is_ascii_digit()))
}

fn model_option_from_raw(
    id: &str,
    explicit_name: Option<&str>,
    description: Option<&str>,
) -> PlaneModelOptionDto {
    let clean_id = id.trim();
    let (base_id, effort) = split_model_effort_slug(clean_id);
    let display_name = explicit_name
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(clean_id))
        .map(str::to_owned)
        .unwrap_or_else(|| humanize_model_slug(base_id.as_deref().unwrap_or(clean_id)));
    let description = description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    PlaneModelOptionDto {
        id: clean_id.to_owned(),
        display_name,
        description,
        base_id,
        effort,
    }
}

/// Parse ACP `session/new` `result.models.availableModels` JSON array into
/// deduplicated [`PlaneModelOptionDto`] entries.
pub fn parse_acp_available_models(val: &Value) -> Vec<PlaneModelOptionDto> {
    let arr = val
        .as_array()
        .or_else(|| val.get("availableModels").and_then(Value::as_array))
        .or_else(|| val.get("models").and_then(Value::as_array));
    let Some(arr) = arr else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in arr {
        let opt = if let Some(s) = item.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                continue;
            }
            model_option_from_raw(trimmed, None, None)
        } else if let Some(obj) = item.as_object() {
            let Some(id) = obj
                .get("modelId")
                .or_else(|| obj.get("id"))
                .or_else(|| obj.get("slug"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = obj
                .get("name")
                .or_else(|| obj.get("displayName"))
                .or_else(|| obj.get("display_name"))
                .and_then(Value::as_str);
            let desc = obj.get("description").and_then(Value::as_str);
            model_option_from_raw(id, name, desc)
        } else {
            continue;
        };
        if seen.insert(opt.id.to_ascii_lowercase()) {
            out.push(opt);
        }
    }
    out
}

/// Parse stdout emitted by `<resolved_agy> models` into deduplicated
/// [`PlaneModelOptionDto`] entries with `base_id` + `effort` grouping metadata.
///
/// Supports JSON (`[...]`, `{"models": [...]}`), pipe tables, whitespace-separated
/// columns, bulleted lists, and plain slug-per-line formats. Ignores headers,
/// dividers, ANSI escape codes, and non-model prose.
pub fn parse_agy_models_output(stdout: &str) -> Vec<PlaneModelOptionDto> {
    let cleaned = strip_ansi_codes(stdout);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if (trimmed.starts_with('[') || trimmed.starts_with('{'))
        && serde_json::from_str::<Value>(trimmed).is_ok()
    {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            let parsed = parse_acp_available_models(&val);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }

    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw_line in trimmed.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // Skip ASCII/Unicode divider lines (`---`, `===`, `───`).
        if line
            .chars()
            .all(|c| matches!(c, '-' | '=' | '+' | '|' | '─' | '┼' | ' '))
        {
            continue;
        }
        // Strip leading bullet / current-selection markers.
        for prefix in ["*", "•", "-", ">", "→"] {
            if let Some(rest) = line.strip_prefix(prefix) {
                let candidate = rest.trim_start();
                if !candidate.is_empty() && candidate.len() < line.len() {
                    line = candidate;
                    break;
                }
            }
        }

        // Split pipe-delimited table rows or multi-space columns.
        let (slug_raw, label_raw, desc_raw) = if line.contains('|') {
            let cols: Vec<&str> = line
                .split('|')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect();
            if cols.is_empty() {
                continue;
            }
            (cols[0], cols.get(1).copied(), cols.get(2).copied())
        } else if line.contains('\t') {
            let cols: Vec<&str> = line
                .split('\t')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect();
            if cols.is_empty() {
                continue;
            }
            (cols[0], cols.get(1).copied(), cols.get(2).copied())
        } else {
            let mut parts = line.split_whitespace();
            let first = match parts.next() {
                Some(f) => f,
                None => continue,
            };
            let rest = line[first.len()..].trim();
            let label = if rest.is_empty() {
                None
            } else {
                // Strip trailing `(default)` tag for cleaner display labels.
                let cleaned_rest = rest
                    .replace("(default)", "")
                    .replace("(current)", "")
                    .trim()
                    .to_owned();
                if cleaned_rest.is_empty() {
                    None
                } else {
                    Some(cleaned_rest)
                }
            };
            let slug =
                first.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | ':' | ';'));
            if !is_valid_model_slug_token(slug) {
                continue;
            }
            let opt = model_option_from_raw(slug, label.as_deref(), None);
            if seen.insert(opt.id.to_ascii_lowercase()) {
                out.push(opt);
            }
            continue;
        };

        let slug = slug_raw.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | ':' | ';'));
        if !is_valid_model_slug_token(slug) {
            continue;
        }
        let clean_label = label_raw
            .map(|s| {
                s.replace("(default)", "")
                    .replace("(current)", "")
                    .trim()
                    .to_owned()
            })
            .filter(|s| !s.is_empty());
        let opt = model_option_from_raw(slug, clean_label.as_deref(), desc_raw);
        if seen.insert(opt.id.to_ascii_lowercase()) {
            out.push(opt);
        }
    }
    out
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

/// Probe Gemini CLI local credential *presence* ONLY (never reads or parses file contents).
pub fn probe_gemini_local_auth_presence() -> PlaneAuthState {
    if std::env::var_os("GEMINI_API_KEY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("GOOGLE_API_KEY").is_some_and(|v| !v.is_empty())
    {
        return PlaneAuthState::Authenticated;
    }
    if let Some(home) = dirs_home_dir() {
        if home.join(".gemini").join("oauth_creds.json").is_file() {
            return PlaneAuthState::Authenticated;
        }
    }
    PlaneAuthState::AuthRequired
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

/// Evergreen official CLI aliases for planes without a standalone token-free
/// model-listing command (Claude Agent only; zero hardcoded `2.5` or `4.6` slugs).
pub fn evergreen_plane_model_aliases(plane_id: &PlaneId) -> Vec<PlaneModelOptionDto> {
    match plane_id.as_str() {
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => vec![
            PlaneModelOptionDto {
                id: "sonnet".to_owned(),
                display_name: "Claude Sonnet (latest)".to_owned(),
                description: Some("CLI alias".to_owned()),
                base_id: None,
                effort: None,
            },
            PlaneModelOptionDto {
                id: "opus".to_owned(),
                display_name: "Claude Opus (latest)".to_owned(),
                description: Some("CLI alias".to_owned()),
                base_id: None,
                effort: None,
            },
            PlaneModelOptionDto {
                id: "haiku".to_owned(),
                display_name: "Claude Haiku (latest)".to_owned(),
                description: Some("CLI alias".to_owned()),
                base_id: None,
                effort: None,
            },
        ],
        _ => Vec::new(),
    }
}

/// Run a bounded, token-free local auth probe for `plane_id`.
pub async fn probe_plane_auth_state(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> PlaneAuthState {
    let cwd = std::env::temp_dir();
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
            let args = vec!["login".to_owned(), "--status".to_owned()];
            match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => classify_agy_auth_probe(out.exit_code, out.timed_out),
                Err(_) => PlaneAuthState::Unknown,
            }
        }
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => {
            let args = vec!["auth".to_owned(), "status".to_owned()];
            match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => classify_claude_auth_probe(
                    out.exit_code,
                    out.timed_out,
                    &out.stdout,
                    &out.stderr,
                ),
                Err(_) => PlaneAuthState::Unknown,
            }
        }
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => {
            let args = vec!["login".to_owned(), "status".to_owned()];
            match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => classify_codex_auth_probe(
                    out.exit_code,
                    out.timed_out,
                    &out.stdout,
                    &out.stderr,
                ),
                Err(_) => PlaneAuthState::Unknown,
            }
        }
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => probe_gemini_local_auth_presence(),
        _ => PlaneAuthState::Unknown,
    }
}

/// Run a bounded, token-free live model list query for `plane_id` when supported.
pub async fn probe_plane_models(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Option<Vec<PlaneModelOptionDto>> {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
            let cwd = std::env::temp_dir();
            let args = vec!["models".to_owned()];
            let out = run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            .ok()?;
            if out.timed_out || !out.success {
                return None;
            }
            let parsed = parse_agy_models_output(&out.stdout);
            (!parsed.is_empty()).then_some(parsed)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_agy_models_output_handles_gemini_4_claude_5_5_and_orchestrator() {
        let raw = "\
\x1b[1mMODEL ID                      DISPLAY NAME                 TIER\x1b[0m
------------------------------------------------------------------
* gemini-4-hydrogen-low         Gemini 4 Hydrogen (Low)      Fast
  gemini-4-hydrogen-medium      Gemini 4 Hydrogen (Medium)   Balanced
  gemini-4-hydrogen-high        Gemini 4 Hydrogen (High)     Deep
  gemini-4-hydrogen-xhigh       Gemini 4 Hydrogen (XHigh)    Max
  gemini-4-neon-high
  gemini-4-carbon-medium
  gemini-pro-orchestrator       Gemini Pro Orchestrator
  claude-sonnet-5-5-high        Claude Sonnet 5.5
  claude-opus-5-5-xhigh         Claude Opus 5.5
";
        let models = parse_agy_models_output(raw);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "gemini-4-hydrogen-low",
                "gemini-4-hydrogen-medium",
                "gemini-4-hydrogen-high",
                "gemini-4-hydrogen-xhigh",
                "gemini-4-neon-high",
                "gemini-4-carbon-medium",
                "gemini-pro-orchestrator",
                "claude-sonnet-5-5-high",
                "claude-opus-5-5-xhigh",
            ]
        );
        let h_xhigh = models
            .iter()
            .find(|m| m.id == "gemini-4-hydrogen-xhigh")
            .unwrap();
        assert_eq!(h_xhigh.base_id.as_deref(), Some("gemini-4-hydrogen"));
        assert_eq!(h_xhigh.effort.as_deref(), Some("xhigh"));

        let orch = models
            .iter()
            .find(|m| m.id == "gemini-pro-orchestrator")
            .unwrap();
        assert_eq!(orch.base_id, None);
        assert_eq!(orch.effort, None);
        assert_eq!(orch.display_name, "Gemini Pro Orchestrator");

        let opus = models
            .iter()
            .find(|m| m.id == "claude-opus-5-5-xhigh")
            .unwrap();
        assert_eq!(opus.base_id.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(opus.effort.as_deref(), Some("xhigh"));
    }

    #[test]
    fn parse_agy_models_output_handles_json_and_deduplicates() {
        let json = r#"{
            "models": [
                {"modelId": "gemini-4-hydrogen-high", "name": "Gemini 4 Hydrogen"},
                {"modelId": "gemini-4-hydrogen-high", "name": "Duplicate"},
                {"modelId": "claude-sonnet-5-5-medium", "name": "Claude Sonnet 5.5"}
            ]
        }"#;
        let models = parse_agy_models_output(json);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gemini-4-hydrogen-high");
        assert_eq!(models[1].id, "claude-sonnet-5-5-medium");
        assert_eq!(models[1].base_id.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(models[1].effort.as_deref(), Some("medium"));
    }

    #[test]
    fn auth_probe_classifiers_never_mark_non_zero_as_authenticated() {
        assert_eq!(
            classify_agy_auth_probe(Some(0), false),
            PlaneAuthState::Authenticated
        );
        assert_eq!(
            classify_agy_auth_probe(Some(1), false),
            PlaneAuthState::AuthRequired
        );
        assert_eq!(
            classify_agy_auth_probe(Some(2), false),
            PlaneAuthState::AuthRequired
        );
        assert_eq!(classify_agy_auth_probe(None, true), PlaneAuthState::Unknown);
        assert_eq!(
            classify_agy_auth_probe(None, false),
            PlaneAuthState::Unknown
        );

        assert_eq!(
            classify_claude_auth_probe(Some(0), false, r#"{"loggedIn":true}"#, ""),
            PlaneAuthState::Authenticated
        );
        assert_eq!(
            classify_claude_auth_probe(Some(0), false, r#"{"loggedIn":false}"#, ""),
            PlaneAuthState::AuthRequired
        );
        assert_eq!(
            classify_claude_auth_probe(Some(1), false, "", "Not logged in"),
            PlaneAuthState::AuthRequired
        );

        assert_eq!(
            classify_codex_auth_probe(Some(0), false, "Logged in using ChatGPT", ""),
            PlaneAuthState::Authenticated
        );
        assert_eq!(
            classify_codex_auth_probe(Some(1), false, "", "Not logged in"),
            PlaneAuthState::AuthRequired
        );
    }

    #[test]
    fn evergreen_aliases_contain_zero_legacy_versions() {
        let claude = evergreen_plane_model_aliases(&PlaneId::claude_agent_cli());
        assert_eq!(claude.len(), 3);
        for m in claude {
            assert!(!m.id.contains("4-6"));
            assert!(!m.id.contains("4-5"));
        }
        assert!(evergreen_plane_model_aliases(&PlaneId::antigravity_acp()).is_empty());
        assert!(evergreen_plane_model_aliases(&PlaneId::gemini_cli_acp()).is_empty());
    }
}
