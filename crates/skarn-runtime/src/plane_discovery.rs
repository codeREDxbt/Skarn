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
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use skarn_protocol::{PlaneAuthState, PlaneId, PlaneModelOptionDto};

use crate::cli_process::{looks_like_auth_error, run_bounded_cli_probe, sanitize_diagnostic_text};

/// Maximum stdout/stderr bytes captured from auth/model CLI probes (64 KiB).
pub const MAX_DISCOVERY_PROBE_BYTES: usize = 64 * 1024;

/// Fast wall-clock timeout for lightweight local auth status probes.
pub const AUTH_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Generous wall-clock timeout for live CLI model listing (`agy models` takes ~6–8s cold).
pub const MODEL_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);

/// Legacy alias matching [`AUTH_PROBE_TIMEOUT`].
pub const DISCOVERY_PROBE_TIMEOUT: Duration = AUTH_PROBE_TIMEOUT;

/// Environment variables forcing `agy` to store and read tokens strictly inside
/// Skarn's isolated profile directory instead of Windows Credential Manager / OS keychain.
pub const AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
pub const AGY_ACP_FORCE_FILE_STORAGE_ENV: &str = "AGY_ACP_FORCE_FILE_STORAGE";
pub const GEMINI_HOME_ENV: &str = "GEMINI_HOME";

/// Canonical Skarn-managed isolated Antigravity profile directories.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AntigravityProfilePaths {
    pub root: PathBuf,
    pub gemini_home: PathBuf,
    pub app_data_dir: PathBuf,
}

/// Derive Skarn's isolated Antigravity profile directory pair under `skarn_app_data_dir`.
pub fn antigravity_profile_paths(skarn_app_data_dir: &Path) -> AntigravityProfilePaths {
    let root = skarn_app_data_dir.join("profiles").join("antigravity");
    let gemini_home = root.join("gemini");
    let app_data_dir = root.join("app-data");
    AntigravityProfilePaths {
        root,
        gemini_home,
        app_data_dir,
    }
}

/// Ensure Skarn's isolated Antigravity profile directories exist with owner-only
/// permissions (`0o700`) on Unix.
pub fn ensure_antigravity_profile_dirs(paths: &AntigravityProfilePaths) -> io::Result<()> {
    for dir in [&paths.root, &paths.gemini_home, &paths.app_data_dir] {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

/// Canonical isolated environment pairs injected into every `agy` subprocess Skarn launches.
pub fn antigravity_isolated_env(paths: &AntigravityProfilePaths) -> Vec<(String, String)> {
    let gemini = skarn_fs::display_path(&paths.gemini_home);
    vec![
        (
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned(),
        ),
        (AGY_ACP_FORCE_FILE_STORAGE_ENV.to_owned(), "1".to_owned()),
        (GEMINI_HOME_ENV.to_owned(), gemini),
    ]
}

/// Consistent `--gemini-dir` / `--app-data-dir` argv pair passed to every `agy acp` invocation.
pub fn antigravity_acp_profile_args(paths: &AntigravityProfilePaths) -> Vec<String> {
    vec![
        "--gemini-dir".to_owned(),
        skarn_fs::display_path(&paths.gemini_home),
        "--app-data-dir".to_owned(),
        skarn_fs::display_path(&paths.app_data_dir),
    ]
}

/// Merge `overrides` onto `base`, letting later entries override matching keys cleanly.
pub fn merge_env_overrides(
    mut base: Vec<(String, String)>,
    overrides: &[(String, String)],
) -> Vec<(String, String)> {
    for (k, v) in overrides {
        if let Some(existing) = base.iter_mut().find(|(ek, _)| ek == k) {
            existing.1 = v.clone();
        } else {
            base.push((k.clone(), v.clone()));
        }
    }
    base
}

/// UTF-8-safe truncation to at most `max_chars` Unicode scalar values (never slices raw bytes).
pub fn truncate_utf8_chars(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = input.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let mut trimmed: String = head.chars().take(max_chars.saturating_sub(1)).collect();
        trimmed.push('…');
        trimmed
    } else {
        head
    }
}

/// Canonical reasoning/thinking effort suffix tiers recognized in live model slugs.
const EFFORT_SUFFIXES: &[&str] = &["xhigh", "high", "medium", "low", "minimal", "max"];

/// Thread-safe, zero-I/O cache of probed auth state, account label, and live discovered models
/// shared between `PlaneUpdater`, `AcpPlane`, and `SkarnRuntime::available_planes`.
#[derive(Default)]
pub struct PlaneDiscoveryCache {
    entries: Mutex<BTreeMap<PlaneId, CachedDiscovery>>,
}

#[derive(Clone, Debug, Default)]
pub struct CachedDiscovery {
    pub auth_state: PlaneAuthState,
    pub account_label: Option<String>,
    pub models: Vec<PlaneModelOptionDto>,
    pub last_refresh_status: Option<String>,
}

/// Outcome of a lightweight local auth status probe (strictly secret-free).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AuthProbeResult {
    pub state: PlaneAuthState,
    pub account_label: Option<String>,
}

/// Honest outcome of a bounded live model discovery query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelProbeOutcome {
    Loaded(Vec<PlaneModelOptionDto>),
    TimedOut(Duration),
    Failed(String),
    Unsupported,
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
            entry.account_label = None;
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
        account_label: Option<String>,
        models: Vec<PlaneModelOptionDto>,
        last_refresh_status: Option<String>,
    ) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        map.insert(
            plane_id.clone(),
            CachedDiscovery {
                auth_state,
                account_label,
                models,
                last_refresh_status,
            },
        );
    }

    pub fn remove(&self, plane_id: &PlaneId) {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(plane_id);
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
            let cut = slug.len() - suffix.len();
            if slug.is_char_boundary(cut) {
                let base = &slug[..cut];
                if !base.is_empty() && !base.ends_with('-') {
                    return (Some(base.to_owned()), Some(effort.to_owned()));
                }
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
            let rest = line.strip_prefix(first).unwrap_or("").trim();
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

/// Run a bounded, token-free local auth probe returning both auth state and safe display identity.
pub async fn probe_plane_auth_state_with_label(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> AuthProbeResult {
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
                Ok(out) => {
                    let state = classify_agy_auth_probe(out.exit_code, out.timed_out);
                    let account_label = if state == PlaneAuthState::Authenticated {
                        extract_agy_account_label(&out.stdout, &out.stderr)
                    } else {
                        None
                    };
                    AuthProbeResult {
                        state,
                        account_label,
                    }
                }
                Err(_) => AuthProbeResult {
                    state: PlaneAuthState::Unknown,
                    account_label: None,
                },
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
                Ok(out) => {
                    let state = classify_claude_auth_probe(
                        out.exit_code,
                        out.timed_out,
                        &out.stdout,
                        &out.stderr,
                    );
                    let account_label = if state == PlaneAuthState::Authenticated {
                        extract_claude_account_label(&out.stdout, &out.stderr)
                    } else {
                        None
                    };
                    AuthProbeResult {
                        state,
                        account_label,
                    }
                }
                Err(_) => AuthProbeResult {
                    state: PlaneAuthState::Unknown,
                    account_label: None,
                },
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
                Ok(out) => {
                    let state = classify_codex_auth_probe(
                        out.exit_code,
                        out.timed_out,
                        &out.stdout,
                        &out.stderr,
                    );
                    let account_label = if state == PlaneAuthState::Authenticated {
                        extract_codex_account_label(&out.stdout, &out.stderr)
                    } else {
                        None
                    };
                    AuthProbeResult {
                        state,
                        account_label,
                    }
                }
                Err(_) => AuthProbeResult {
                    state: PlaneAuthState::Unknown,
                    account_label: None,
                },
            }
        }
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => probe_gemini_local_auth_presence_with_label(),
        _ => AuthProbeResult {
            state: PlaneAuthState::Unknown,
            account_label: None,
        },
    }
}

/// Run a bounded, token-free local auth probe for `plane_id`.
pub async fn probe_plane_auth_state(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> PlaneAuthState {
    probe_plane_auth_state_with_label(plane_id, exe, extra_env, timeout)
        .await
        .state
}

/// Run a bounded, token-free live model list query returning an honest outcome
/// (distinguishing timeout, CLI stderr failure, empty output, and loaded models).
pub async fn probe_plane_models_detailed(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> ModelProbeOutcome {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
            let cwd = std::env::temp_dir();
            let args = vec!["models".to_owned()];
            let out = match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => out,
                Err(err) => {
                    return ModelProbeOutcome::Failed(truncate_utf8_chars(
                        &sanitize_diagnostic_text(&format!("Model refresh failed: {err}")),
                        120,
                    ));
                }
            };
            if out.timed_out {
                return ModelProbeOutcome::TimedOut(timeout);
            }
            if !out.success {
                let raw = if !out.stderr.trim().is_empty() {
                    out.stderr.as_str()
                } else {
                    out.stdout.as_str()
                };
                let sanitized = sanitize_diagnostic_text(raw);
                let first_line = sanitized
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("");
                let msg = if !first_line.is_empty() {
                    truncate_utf8_chars(first_line, 120)
                } else if let Some(code) = out.exit_code {
                    format!("Model refresh failed (exit {code})")
                } else {
                    "Model refresh failed".to_owned()
                };
                return ModelProbeOutcome::Failed(msg);
            }
            let parsed = parse_agy_models_output(&out.stdout);
            if parsed.is_empty() {
                ModelProbeOutcome::Failed("No models returned".to_owned())
            } else {
                ModelProbeOutcome::Loaded(parsed)
            }
        }
        _ => ModelProbeOutcome::Unsupported,
    }
}

/// Run a bounded, token-free live model list query for `plane_id` when supported.
pub async fn probe_plane_models(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Option<Vec<PlaneModelOptionDto>> {
    match probe_plane_models_detailed(plane_id, exe, extra_env, timeout).await {
        ModelProbeOutcome::Loaded(models) => Some(models),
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
    fn parse_agy_models_output_handles_captured_live_tab_separated_models() {
        let raw = "Fetching available models...\n\
gemini-helium-high\tGemini Helium (High)\n\
gemini-helium-xhigh\tGemini Helium (XHigh)\n\
gemini-helium-medium\tGemini Helium (Medium)\n\
gemini-helium-low\tGemini Helium (Low)\n\
gemini-4-hydrogen-high\tGemini Hydrogen (High)\n\
gemini-4-hydrogen-xhigh\tGemini Hydrogen (XHigh)\n\
gemini-4-hydrogen-medium\tGemini Hydrogen (Medium)\n\
gemini-4-hydrogen-low\tGemini Hydrogen (Low)\n";
        let models = parse_agy_models_output(raw);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "gemini-helium-high",
                "gemini-helium-xhigh",
                "gemini-helium-medium",
                "gemini-helium-low",
                "gemini-4-hydrogen-high",
                "gemini-4-hydrogen-xhigh",
                "gemini-4-hydrogen-medium",
                "gemini-4-hydrogen-low",
            ]
        );
        assert_eq!(models[0].base_id.as_deref(), Some("gemini-helium"));
        assert_eq!(models[0].effort.as_deref(), Some("high"));
        assert_eq!(models[0].display_name, "Gemini Helium (High)");
        assert_eq!(models[4].base_id.as_deref(), Some("gemini-4-hydrogen"));
        assert_eq!(models[4].effort.as_deref(), Some("high"));
        assert_eq!(models[4].display_name, "Gemini Hydrogen (High)");
    }

    #[test]
    fn discovery_timeouts_are_split_for_auth_and_live_models() {
        assert_eq!(AUTH_PROBE_TIMEOUT, Duration::from_secs(5));
        assert_eq!(MODEL_DISCOVERY_TIMEOUT, Duration::from_secs(20));
        assert!(MODEL_DISCOVERY_TIMEOUT > AUTH_PROBE_TIMEOUT);
    }

    #[test]
    fn account_label_extraction_is_accurate_and_never_leaks_secrets() {
        // Real captured `agy login --status` format.
        assert_eq!(
            extract_agy_account_label("Signed in as alice@example.com (Google OAuth).\n", ""),
            Some("alice@example.com (Google OAuth)".to_owned())
        );
        assert_eq!(
            extract_agy_account_label("", "Error: not signed in; run 'agy.exe login' to sign in"),
            None
        );

        // Real captured `claude auth status` JSON without email/org.
        let claude_real = r#"{
            "loggedIn": true,
            "authMethod": "oauth_token",
            "apiProvider": "firstParty",
            "apiKeySource": "ANTHROPIC_API_KEY"
        }"#;
        assert_eq!(
            extract_claude_account_label(claude_real, ""),
            Some("OAuth".to_owned())
        );
        // JSON with email + org + subscriptionType.
        let claude_rich = r#"{
            "loggedIn": true,
            "email": "bob@acme.io",
            "orgName": "Acme",
            "subscriptionType": "max"
        }"#;
        assert_eq!(
            extract_claude_account_label(claude_rich, ""),
            Some("bob@acme.io · Acme · max".to_owned())
        );
        assert_eq!(
            extract_claude_account_label(r#"{"loggedIn":false,"email":"bob@acme.io"}"#, ""),
            None
        );

        // Simulated `codex login status` with masked API key — NEVER echo the key fragment!
        let codex_key = "API key configured - sk-test-***redacted\nAuthentication is checked when you send a request.";
        let codex_label = extract_codex_account_label(codex_key, "").expect("codex label");
        assert_eq!(codex_label, "API key configured");
        assert!(!codex_label.contains("sk-"));
        assert!(!codex_label.contains("redacted"));
        assert_eq!(
            extract_codex_account_label("Logged in using ChatGPT", ""),
            Some("ChatGPT".to_owned())
        );
        assert_eq!(
            extract_codex_account_label("Logged in using ChatGPT (dev@example.com)", ""),
            Some("dev@example.com (ChatGPT)".to_owned())
        );

        // Secret tokens are always rejected by sanitize_account_label.
        assert_eq!(sanitize_account_label("sk-1234567890abcdef"), None);
        assert_eq!(sanitize_account_label("Bearer secret_token"), None);
        assert_eq!(sanitize_account_label("ya29.a0AfH6SM"), None);
        assert_eq!(sanitize_account_label("eyJhbGciOiJIUzI1NiJ9"), None);
    }

    #[test]
    fn antigravity_isolated_profile_helper_sets_required_env_and_args() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = antigravity_profile_paths(tmp.path());
        assert!(paths
            .gemini_home
            .ends_with(Path::new("profiles").join("antigravity").join("gemini")));
        assert!(paths
            .app_data_dir
            .ends_with(Path::new("profiles").join("antigravity").join("app-data")));
        ensure_antigravity_profile_dirs(&paths).expect("create isolated profile dirs");
        assert!(paths.gemini_home.is_dir());
        assert!(paths.app_data_dir.is_dir());

        let env = antigravity_isolated_env(&paths);
        assert!(env.contains(&(
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(AGY_ACP_FORCE_FILE_STORAGE_ENV.to_owned(), "1".to_owned())));
        assert!(env.contains(&(
            GEMINI_HOME_ENV.to_owned(),
            skarn_fs::display_path(&paths.gemini_home)
        )));

        let args = antigravity_acp_profile_args(&paths);
        assert_eq!(args[0], "--gemini-dir");
        assert_eq!(args[1], skarn_fs::display_path(&paths.gemini_home));
        assert_eq!(args[2], "--app-data-dir");
        assert_eq!(args[3], skarn_fs::display_path(&paths.app_data_dir));
    }

    #[test]
    fn truncate_utf8_chars_handles_multibyte_text_without_panicking() {
        let s = "héllo 🌍世界 — error";
        let cut = truncate_utf8_chars(s, 8);
        assert!(cut.chars().count() <= 8);
        assert!(cut.ends_with('…'));
        assert_eq!(truncate_utf8_chars("ok", 10), "ok");
        assert_eq!(truncate_utf8_chars("ok", 0), "");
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
