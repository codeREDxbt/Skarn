use std::collections::BTreeSet;

use serde_json::Value;
use skarn_protocol::{PlaneId, PlaneModelOptionDto};

/// Canonical reasoning/thinking effort suffix tiers recognized in live model slugs.
const EFFORT_SUFFIXES: &[&str] = &["xhigh", "high", "medium", "low", "minimal", "max"];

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
        supported_efforts: Vec::new(),
        default_effort: None,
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

/// Verified Claude Code `--effort <level>` tiers from `claude --help`.
pub const CLAUDE_SUPPORTED_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
/// Balanced default effort tier for Claude Code aliases when no preference is stored.
pub const CLAUDE_DEFAULT_EFFORT: &str = "medium";

fn claude_supported_efforts() -> Vec<String> {
    CLAUDE_SUPPORTED_EFFORTS
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

fn sanitize_discovered_effort(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return None;
    }
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphanumeric() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn parse_codex_reasoning_efforts(
    obj: &serde_json::Map<String, Value>,
) -> (Vec<String>, Option<String>) {
    let mut supported: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    if let Some(arr) = obj
        .get("supportedReasoningEfforts")
        .or_else(|| obj.get("supported_reasoning_efforts"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let raw = item.as_str().or_else(|| {
                item.as_object().and_then(|entry| {
                    entry
                        .get("reasoningEffort")
                        .or_else(|| entry.get("reasoning_effort"))
                        .or_else(|| entry.get("effort"))
                        .or_else(|| entry.get("value"))
                        .and_then(Value::as_str)
                })
            });
            if let Some(clean) = raw.and_then(sanitize_discovered_effort) {
                if seen.insert(clean.clone()) {
                    supported.push(clean);
                }
            }
        }
    }
    let default_effort = obj
        .get("defaultReasoningEffort")
        .or_else(|| obj.get("default_reasoning_effort"))
        .and_then(Value::as_str)
        .and_then(sanitize_discovered_effort)
        .filter(|d| supported.is_empty() || supported.iter().any(|s| s == d));
    (supported, default_effort)
}

/// Evergreen official CLI aliases for planes without a standalone token-free
/// model-listing command (Claude Agent only; zero hardcoded legacy version pins).
///
/// Matches the official aliases documented by `claude --help` (`fable`, `opus`,
/// `sonnet`, `haiku`, `opusplan`) and verified `--effort` levels
/// (`low`, `medium`, `high`, `xhigh`, `max`).
pub fn evergreen_plane_model_aliases(plane_id: &PlaneId) -> Vec<PlaneModelOptionDto> {
    match plane_id.as_str() {
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => {
            let efforts = claude_supported_efforts();
            let default_effort = Some(CLAUDE_DEFAULT_EFFORT.to_owned());
            vec![
                PlaneModelOptionDto {
                    id: "sonnet".to_owned(),
                    display_name: "Claude Sonnet (latest)".to_owned(),
                    description: Some("CLI alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts.clone(),
                    default_effort: default_effort.clone(),
                },
                PlaneModelOptionDto {
                    id: "opus".to_owned(),
                    display_name: "Claude Opus (latest)".to_owned(),
                    description: Some("CLI alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts.clone(),
                    default_effort: default_effort.clone(),
                },
                PlaneModelOptionDto {
                    id: "haiku".to_owned(),
                    display_name: "Claude Haiku (latest)".to_owned(),
                    description: Some("CLI alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts.clone(),
                    default_effort: default_effort.clone(),
                },
                PlaneModelOptionDto {
                    id: "fable".to_owned(),
                    display_name: "Claude Fable (latest)".to_owned(),
                    description: Some("CLI alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts.clone(),
                    default_effort: default_effort.clone(),
                },
                PlaneModelOptionDto {
                    id: "opusplan".to_owned(),
                    display_name: "Claude Opus Plan (Opus → Sonnet)".to_owned(),
                    description: Some("Hybrid alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts,
                    default_effort,
                },
            ]
        }
        _ => Vec::new(),
    }
}

/// Parse a Codex App Server `model/list` JSON-RPC response payload.
/// Accepts both `result.data` (OpenAI Codex protocol) and `result.models`.
pub fn parse_codex_models_response(val: &Value) -> Vec<PlaneModelOptionDto> {
    let container = val.get("result").unwrap_or(val);
    let items = container
        .get("data")
        .or_else(|| container.get("models"))
        .and_then(Value::as_array);
    let Some(arr) = items else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if obj.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let raw_id = obj
            .get("id")
            .or_else(|| obj.get("model"))
            .or_else(|| obj.get("modelId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if raw_id.is_empty() || raw_id.len() > 128 || raw_id.starts_with('-') {
            continue;
        }
        if !seen.insert(raw_id.to_ascii_lowercase()) {
            continue;
        }
        let explicit_name = obj
            .get("displayName")
            .or_else(|| obj.get("display_name"))
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let (base_id, effort) = split_model_effort_slug(raw_id);
        let (supported_efforts, default_effort) = parse_codex_reasoning_efforts(obj);
        let display_name = explicit_name
            .map(str::to_owned)
            .unwrap_or_else(|| humanize_model_slug(base_id.as_deref().unwrap_or(raw_id)));
        out.push(PlaneModelOptionDto {
            id: raw_id.to_owned(),
            display_name,
            description,
            base_id,
            effort,
            supported_efforts,
            default_effort,
        });
    }
    out
}
