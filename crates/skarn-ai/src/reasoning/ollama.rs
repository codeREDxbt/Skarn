//! Ollama `/api/show` metadata parsing, bounded cache, and provider budget mappings.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use super::capability::{infer_reasoning_capability, levels, ReasoningCapability, ReasoningKind};
use super::discovery::extract_string_list;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedOllamaShow {
    pub reasoning: Option<ReasoningCapability>,
    pub supports_vision: Option<bool>,
    pub supports_tools: Option<bool>,
    pub is_embedding: bool,
}

const MAX_OLLAMA_SHOW_CACHE: usize = 512;

fn ollama_show_cache() -> &'static Mutex<HashMap<String, CachedOllamaShow>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedOllamaShow>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn ollama_root_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    for suffix in [
        "/v1/chat/completions",
        "/api/chat",
        "/api/tags",
        "/api",
        "/v1",
    ] {
        if let Some(root) = trimmed.strip_suffix(suffix) {
            return root.trim_end_matches('/').to_owned();
        }
    }
    trimmed.to_owned()
}

pub fn get_cached_ollama_show(base_url: &str, model_id: &str) -> Option<CachedOllamaShow> {
    let key = format!("{}::{}", ollama_root_url(base_url), model_id.trim());
    ollama_show_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .cloned()
}

pub fn put_cached_ollama_show(base_url: &str, model_id: &str, entry: CachedOllamaShow) {
    let key = format!("{}::{}", ollama_root_url(base_url), model_id.trim());
    let mut cache = ollama_show_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if cache.len() >= MAX_OLLAMA_SHOW_CACHE && !cache.contains_key(&key) {
        cache.clear();
    }
    cache.insert(key, entry);
}

/// Parse an Ollama `POST /api/show` JSON response into reasoning, vision, and tool flags.
pub fn parse_ollama_show_response(model_id: &str, value: &Value) -> CachedOllamaShow {
    let mut supports_vision = None;
    let mut supports_tools = None;
    let mut has_thinking_cap = false;
    let mut is_embedding = false;

    if let Some(caps) = value.get("capabilities").and_then(Value::as_array) {
        let cap_strs: Vec<String> = caps
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();
        has_thinking_cap = cap_strs.iter().any(|c| c == "thinking" || c == "reasoning");
        if cap_strs.iter().any(|c| c == "vision") {
            supports_vision = Some(true);
        }
        if cap_strs.iter().any(|c| c == "tools") {
            supports_tools = Some(true);
        } else if !cap_strs.is_empty() {
            supports_tools = Some(false);
        }
        if cap_strs
            .iter()
            .any(|c| c == "embedding" || c == "embeddings")
            && !cap_strs
                .iter()
                .any(|c| c == "completion" || c == "chat" || c == "tools")
        {
            is_embedding = true;
            supports_tools = Some(false);
        }
    }

    let thinking_obj = value.get("thinking").and_then(Value::as_object);
    let thinking_values = extract_string_list(thinking_obj.and_then(|t| t.get("values")));
    let thinking_default = thinking_obj
        .and_then(|t| t.get("default"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let thinking_mandatory = thinking_obj
        .and_then(|t| t.get("mandatory"))
        .and_then(Value::as_bool);

    let reasoning = if let Some(values) = thinking_values.filter(|v| !v.is_empty()) {
        let mandatory = thinking_mandatory
            .unwrap_or_else(|| !values.iter().any(|l| l == "none" || l == "disabled"));
        Some(ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: values,
            default_level: thinking_default,
            mandatory,
            supports_custom_passthrough: false,
        })
    } else if has_thinking_cap {
        let inferred = infer_reasoning_capability(model_id);
        if inferred.is_native() {
            let mut cap = inferred;
            if let Some(def) = thinking_default {
                cap.default_level = Some(def);
            }
            if let Some(mand) = thinking_mandatory {
                cap.mandatory = mand;
            }
            Some(cap)
        } else {
            Some(ReasoningCapability {
                kind: ReasoningKind::Toggle,
                supported_levels: levels(&["disabled", "enabled"]),
                default_level: thinking_default.or_else(|| Some("disabled".to_owned())),
                mandatory: thinking_mandatory.unwrap_or(false),
                supports_custom_passthrough: false,
            })
        }
    } else if value.get("capabilities").is_some() {
        // `/api/show` reported capabilities explicitly without `"thinking"`.
        let inferred = infer_reasoning_capability(model_id);
        if inferred.is_native() {
            Some(inferred)
        } else {
            Some(ReasoningCapability::none())
        }
    } else {
        None
    };

    CachedOllamaShow {
        reasoning,
        supports_vision,
        supports_tools,
        is_embedding,
    }
}

/// Map normalized effort levels to Gemini 2.5 `thinkingBudget` token counts.
pub fn gemini_thinking_budget(effort: &str) -> i32 {
    match effort {
        "none" | "disabled" => 0,
        "minimal" => 512,
        "low" => 1024,
        "medium" => 8192,
        "high" | "xhigh" | "max" => 24576,
        _ => 8192,
    }
}

/// Map normalized effort levels to Anthropic Claude 3.7 `thinking.budget_tokens`.
pub fn anthropic_thinking_budget(effort: &str) -> u32 {
    match effort {
        "low" => 2048,
        "medium" => 8192,
        "high" | "xhigh" | "max" => 16384,
        _ => 8192,
    }
}
