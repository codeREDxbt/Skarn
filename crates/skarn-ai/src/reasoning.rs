//! Per-model reasoning capability discovery, family tables, and native wire passthrough.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The structural shape of a model's reasoning/thinking control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningKind {
    #[default]
    None,
    Toggle,
    Levels,
    Budget,
}

/// Structured per-model reasoning/thinking capability discovered from provider
/// metadata or exact model-family tables.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReasoningCapability {
    #[serde(default)]
    pub kind: ReasoningKind,
    /// Exact native wire values (e.g. `["low", "medium", "high", "xhigh"]`).
    #[serde(default)]
    pub supported_levels: Vec<String>,
    /// Native default level (or `"enabled"`/`"disabled"` for toggle), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_level: Option<String>,
    /// When true, thinking cannot be disabled (hide `"none"` / off option).
    #[serde(default)]
    pub mandatory: bool,
    /// True for custom OpenAI-compatible endpoints allowing unverified passthrough.
    #[serde(default)]
    pub supports_custom_passthrough: bool,
}

impl ReasoningCapability {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn is_none(&self) -> bool {
        self.kind == ReasoningKind::None
    }

    pub fn is_native(&self) -> bool {
        self.kind != ReasoningKind::None
    }

    pub fn is_supported(&self) -> bool {
        self.kind != ReasoningKind::None || self.supports_custom_passthrough
    }

    pub fn is_unsupported(&self) -> bool {
        self.kind == ReasoningKind::None && !self.supports_custom_passthrough
    }
}

/// Provider wire family used for reasoning effort serialization and discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    OpenAi,
    Anthropic,
    OpenRouter,
    GeminiNative,
    GeminiOpenAi,
    DeepSeek,
    Glm,
    Nvidia,
    Ollama,
    Custom,
}

impl ProviderKind {
    pub fn detect(base_url: &str, model_id: &str) -> Self {
        let base_lower = base_url.trim().to_ascii_lowercase();
        let leaf = model_leaf(model_id);

        if base_lower.contains("openrouter.ai") {
            return Self::OpenRouter;
        }
        if base_lower.contains("11434") || base_lower.contains("ollama") {
            return Self::Ollama;
        }
        if base_lower.contains("api.anthropic.com") {
            return Self::Anthropic;
        }
        if base_lower.contains("generativelanguage.googleapis.com") {
            if base_lower.contains("/openai") {
                return Self::GeminiOpenAi;
            }
            return Self::GeminiNative;
        }
        if base_lower.contains("/v1beta/openai") {
            return Self::GeminiOpenAi;
        }
        if base_lower.contains("api.deepseek.com") {
            return Self::DeepSeek;
        }
        if base_lower.contains("bigmodel.cn") || base_lower.contains("z.ai") {
            return Self::Glm;
        }
        if base_lower.contains("nvidia.com") {
            return Self::Nvidia;
        }
        if base_lower.contains("api.openai.com") {
            return Self::OpenAi;
        }

        // Fallback to model family when routed through a generic base URL (e.g. proxy or test server).
        if leaf.starts_with("claude-") {
            Self::Anthropic
        } else if leaf.starts_with("gemini-") {
            if base_lower.ends_with("/v1beta") {
                Self::GeminiNative
            } else {
                Self::GeminiOpenAi
            }
        } else if leaf.starts_with("deepseek-reasoner")
            || leaf.starts_with("deepseek-r1")
            || leaf.starts_with("deepseek-v3.1")
            || leaf.starts_with("deepseek-v3.2")
            || leaf.starts_with("deepseek-chat")
        {
            Self::DeepSeek
        } else if leaf.starts_with("glm-4.5")
            || leaf.starts_with("glm-4.6")
            || leaf.starts_with("glm-4.7")
            || leaf.starts_with("glm-5")
            || leaf.starts_with("glm-z1")
        {
            Self::Glm
        } else if is_known_openai_family(&leaf) {
            Self::OpenAi
        } else {
            Self::Custom
        }
    }
}

pub(crate) fn model_leaf(model_id: &str) -> String {
    let lower = model_id.trim().to_ascii_lowercase();
    lower
        .rsplit('/')
        .next()
        .unwrap_or(lower.as_str())
        .to_owned()
}

fn is_known_openai_family(leaf: &str) -> bool {
    leaf.starts_with("o1")
        || leaf.starts_with("o3")
        || leaf.starts_with("o4")
        || leaf.starts_with("gpt-5")
        || leaf.starts_with("gpt-4")
        || leaf.starts_with("gpt-3.5")
}

fn levels(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

/// True when `val` is a valid OpenAI / NVIDIA NIM / OpenAI-compatible
/// `reasoning_effort` wire value (never `"enabled"` or `"disabled"`).
pub fn is_valid_openai_reasoning_effort(val: &str) -> bool {
    matches!(
        val,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    )
}

/// Normalize legacy UI labels (`quick`, `standard`, `max`, `off`) and wire values.
/// Returns `None` when unset or `"default"`.
pub fn normalize_reasoning_effort(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "" | "default" => None,
        "quick" => Some("low".to_owned()),
        "standard" => Some("medium".to_owned()),
        "off" => Some("none".to_owned()),
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "enabled"
        | "disabled" => Some(trimmed),
        _ => None,
    }
}

/// Normalize and validate a requested effort string against a resolved
/// [`ReasoningCapability`]. Returns `None` when the wire field MUST be omitted
/// completely (e.g. unset, `"default"`, unsupported model, mandatory conflict, or
/// `"none"`/`"minimal"` on Anthropic or `"minimal"` on Gemini 4).
pub fn resolve_effort_for_capability(
    raw: Option<&str>,
    cap: &ReasoningCapability,
) -> Option<String> {
    let normalized = raw.and_then(normalize_reasoning_effort)?;

    if cap.kind == ReasoningKind::None {
        return None;
    }

    if cap.kind == ReasoningKind::Toggle {
        return match normalized.as_str() {
            "none" | "disabled" => (!cap.mandatory).then(|| "disabled".to_owned()),
            "enabled" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" => {
                Some("enabled".to_owned())
            }
            _ => None,
        };
    }

    // Levels or Budget
    let candidate = match normalized.as_str() {
        "max" if !cap.supported_levels.iter().any(|l| l == "max") => {
            if cap.supported_levels.iter().any(|l| l == "high") {
                "high".to_owned()
            } else {
                return None;
            }
        }
        "xhigh" if !cap.supported_levels.iter().any(|l| l == "xhigh") => {
            if cap.supported_levels.iter().any(|l| l == "high") {
                "high".to_owned()
            } else {
                return None;
            }
        }
        "enabled" => cap
            .default_level
            .clone()
            .filter(|d| d != "none" && d != "disabled")
            .or_else(|| {
                cap.supported_levels
                    .iter()
                    .find(|l| *l == "medium")
                    .cloned()
                    .or_else(|| {
                        cap.supported_levels
                            .iter()
                            .find(|l| *l != "none" && *l != "disabled")
                            .cloned()
                    })
            })?,
        "disabled" => "none".to_owned(),
        other => other.to_owned(),
    };

    if candidate == "none" && cap.mandatory {
        return None;
    }

    if cap.supported_levels.iter().any(|l| l == &candidate) {
        Some(candidate)
    } else {
        None
    }
}

/// Infer capability strictly from a model id (family table).
pub fn infer_reasoning_capability(model_id: &str) -> ReasoningCapability {
    let leaf = model_leaf(model_id);
    if leaf.is_empty() {
        return ReasoningCapability::none();
    }

    // OpenAI non-reasoning
    if leaf.starts_with("gpt-5-chat")
        || leaf.starts_with("gpt-4o")
        || leaf.starts_with("gpt-4.1")
        || leaf == "gpt-4"
        || leaf.starts_with("gpt-4-")
        || leaf.starts_with("gpt-3.5")
    {
        return ReasoningCapability::none();
    }

    // OpenAI reasoning
    if leaf.starts_with("o1") || leaf.starts_with("o3") || leaf.starts_with("o4") {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["low", "medium", "high"]),
            default_level: Some("medium".to_owned()),
            mandatory: true,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("gpt-5.1")
        || leaf.starts_with("gpt-5.2")
        || leaf.starts_with("gpt-5.3")
        || leaf.starts_with("gpt-5-codex")
        || leaf.starts_with("gpt-5-pro")
    {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["none", "minimal", "low", "medium", "high", "xhigh"]),
            default_level: Some("medium".to_owned()),
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("gpt-5") {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["minimal", "low", "medium", "high"]),
            default_level: Some("medium".to_owned()),
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }

    // Anthropic
    if leaf.starts_with("claude-3-5")
        || leaf.starts_with("claude-3.5")
        || leaf.starts_with("claude-3-haiku")
        || leaf.starts_with("claude-3-sonnet")
        || leaf.starts_with("claude-3-opus")
    {
        return ReasoningCapability::none();
    }
    if leaf.starts_with("claude-3-7") || leaf.starts_with("claude-3.7") {
        return ReasoningCapability {
            kind: ReasoningKind::Budget,
            supported_levels: levels(&["low", "medium", "high"]),
            default_level: None,
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("claude-opus-4-6")
        || leaf.starts_with("claude-opus-4.6")
        || leaf.starts_with("claude-opus-4-7")
        || leaf.starts_with("claude-opus-4.7")
        || leaf.starts_with("claude-sonnet-4-6")
        || leaf.starts_with("claude-sonnet-4.6")
        || leaf.starts_with("claude-sonnet-4-7")
        || leaf.starts_with("claude-sonnet-4.7")
        || leaf.starts_with("claude-4-6")
        || leaf.starts_with("claude-4.6")
        || leaf.starts_with("claude-4-7")
        || leaf.starts_with("claude-4.7")
    {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["low", "medium", "high", "xhigh", "max"]),
            default_level: None,
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("claude-opus-4") {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["low", "medium", "high", "max"]),
            default_level: None,
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("claude-sonnet-4")
        || leaf.starts_with("claude-haiku-4")
        || leaf.starts_with("claude-4")
    {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["low", "medium", "high"]),
            default_level: None,
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }

    // Google Gemini
    if leaf.starts_with("gemini-1.")
        || (leaf.starts_with("gemini-2.0") && !leaf.contains("thinking"))
    {
        return ReasoningCapability::none();
    }
    if leaf.starts_with("gemini-2.5-pro") {
        return ReasoningCapability {
            kind: ReasoningKind::Budget,
            supported_levels: levels(&["low", "medium", "high"]),
            default_level: Some("medium".to_owned()),
            mandatory: true,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("gemini-2.5") {
        return ReasoningCapability {
            kind: ReasoningKind::Budget,
            supported_levels: levels(&["none", "low", "medium", "high"]),
            default_level: Some("medium".to_owned()),
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("gemini-3") {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["minimal", "low", "medium", "high"]),
            default_level: Some("medium".to_owned()),
            mandatory: leaf.contains("pro"),
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("gemini-4") {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["low", "medium", "high", "xhigh"]),
            default_level: Some("medium".to_owned()),
            mandatory: leaf.contains("pro"),
            supports_custom_passthrough: false,
        };
    }

    // DeepSeek & GLM
    if leaf.starts_with("deepseek-reasoner") || leaf.starts_with("deepseek-r1") {
        return ReasoningCapability {
            kind: ReasoningKind::Toggle,
            supported_levels: levels(&["enabled"]),
            default_level: Some("enabled".to_owned()),
            mandatory: true,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("deepseek-v3.1")
        || leaf.starts_with("deepseek-v3.2")
        || leaf.starts_with("deepseek-chat")
        || leaf.starts_with("glm-4.5")
        || leaf.starts_with("glm-4.6")
        || leaf.starts_with("glm-4.7")
        || leaf.starts_with("glm-5")
        || leaf.starts_with("glm-z1")
    {
        return ReasoningCapability {
            kind: ReasoningKind::Toggle,
            supported_levels: levels(&["disabled", "enabled"]),
            default_level: Some("disabled".to_owned()),
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }

    // NVIDIA Nemotron 3.5+
    if leaf.starts_with("nemotron-3.5") || leaf.starts_with("nvidia-nemotron-3.5") {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["none", "low", "high"]),
            default_level: Some("high".to_owned()),
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }

    // Open-weight & Ollama families
    if leaf.starts_with("gpt-oss") {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["low", "medium", "high"]),
            default_level: Some("medium".to_owned()),
            mandatory: true,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("qwq") {
        return ReasoningCapability {
            kind: ReasoningKind::Toggle,
            supported_levels: levels(&["enabled"]),
            default_level: Some("enabled".to_owned()),
            mandatory: true,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("kimi-k3") {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["low", "high", "max"]),
            default_level: Some("high".to_owned()),
            mandatory: true,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("qwen3")
        || leaf.starts_with("kimi-k2.5")
        || leaf.starts_with("kimi-k2-thinking")
        || leaf.contains("thinking")
    {
        return ReasoningCapability {
            kind: ReasoningKind::Toggle,
            supported_levels: levels(&["disabled", "enabled"]),
            default_level: Some("disabled".to_owned()),
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }
    if leaf.starts_with("minimax-m") {
        return ReasoningCapability {
            kind: ReasoningKind::Levels,
            supported_levels: levels(&["low", "medium", "high"]),
            default_level: Some("medium".to_owned()),
            mandatory: false,
            supports_custom_passthrough: false,
        };
    }

    ReasoningCapability::none()
}

/// Infer multimodal vision support from model id / family.
pub fn infer_vision_support(model_id: &str) -> bool {
    let leaf = model_leaf(model_id);
    if leaf.is_empty() {
        return false;
    }
    if leaf.starts_with("gpt-4o")
        || leaf.starts_with("gpt-4.1")
        || leaf.starts_with("gpt-4-turbo")
        || leaf.starts_with("gpt-5")
        || leaf.starts_with("o1")
        || (leaf.starts_with("o3") && !leaf.starts_with("o3-mini"))
        || leaf.starts_with("o4")
        || leaf.starts_with("claude-3")
        || leaf.starts_with("claude-4")
        || leaf.starts_with("claude-sonnet-4")
        || leaf.starts_with("claude-opus-4")
        || leaf.starts_with("claude-haiku-4")
        || leaf.starts_with("gemini-")
        || leaf.contains("vision")
        || leaf.contains("-vl")
        || leaf.starts_with("glm-4v")
        || leaf.starts_with("glm-4.5v")
        || leaf.starts_with("glm-4.6v")
        || leaf.starts_with("kimi-k2.5")
        || leaf.starts_with("kimi-k3")
    {
        return true;
    }
    false
}

/// Extract structured reasoning capability from provider JSON metadata (OpenRouter,
/// Skarn `Model` JSON, Ollama, or generic gateway payloads).
pub fn extract_explicit_reasoning_capability(value: &Value) -> Option<ReasoningCapability> {
    if let Some(obj) = value.get("reasoning_capability").and_then(Value::as_object) {
        if let Ok(mut cap) =
            serde_json::from_value::<ReasoningCapability>(Value::Object(obj.clone()))
        {
            cap.supports_custom_passthrough = false;
            return Some(cap);
        }
    }
    // Legacy tri-state string fallback
    if let Some(legacy) = value.get("reasoning_capability").and_then(Value::as_str) {
        match legacy {
            "unsupported" => return Some(ReasoningCapability::none()),
            "native" => {
                let id = value
                    .get("id")
                    .or_else(|| value.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let inferred = infer_reasoning_capability(id);
                return Some(if inferred.is_native() {
                    inferred
                } else {
                    ReasoningCapability {
                        kind: ReasoningKind::Levels,
                        supported_levels: levels(&["low", "medium", "high"]),
                        default_level: None,
                        mandatory: false,
                        supports_custom_passthrough: false,
                    }
                });
            }
            _ => {}
        }
    }

    let reasoning_obj = value.get("reasoning").and_then(Value::as_object);
    let supported_efforts = extract_string_list(
        value
            .get("supported_efforts")
            .or_else(|| reasoning_obj.and_then(|r| r.get("supported_efforts")))
            .or_else(|| reasoning_obj.and_then(|r| r.get("efforts"))),
    );
    let default_effort = value
        .get("default_effort")
        .or_else(|| reasoning_obj.and_then(|r| r.get("default_effort")))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let mandatory = value
        .get("mandatory")
        .or_else(|| value.get("reasoning_mandatory"))
        .or_else(|| reasoning_obj.and_then(|r| r.get("mandatory")))
        .and_then(Value::as_bool);
    let supports_max_tokens = value
        .get("supports_max_tokens")
        .or_else(|| reasoning_obj.and_then(|r| r.get("supports_max_tokens")))
        .and_then(Value::as_bool);

    if let Some(efforts) = supported_efforts {
        if !efforts.is_empty() {
            let is_mandatory = mandatory
                .unwrap_or_else(|| !efforts.iter().any(|l| l == "none" || l == "disabled"));
            return Some(ReasoningCapability {
                kind: ReasoningKind::Levels,
                supported_levels: efforts,
                default_level: default_effort,
                mandatory: is_mandatory,
                supports_custom_passthrough: false,
            });
        }
    }

    if let Some(flag) = value
        .get("supports_reasoning")
        .or_else(|| value.get("reasoning"))
        .or_else(|| value.get("thinking"))
        .and_then(Value::as_bool)
    {
        if !flag {
            return Some(ReasoningCapability::none());
        }
        let id = value
            .get("id")
            .or_else(|| value.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let inferred = infer_reasoning_capability(id);
        return Some(if inferred.is_native() {
            inferred
        } else {
            ReasoningCapability {
                kind: ReasoningKind::Levels,
                supported_levels: levels(&["low", "medium", "high"]),
                default_level: default_effort,
                mandatory: mandatory.unwrap_or(false),
                supports_custom_passthrough: false,
            }
        });
    }

    if let Some(caps) = value.get("capabilities").and_then(Value::as_object) {
        for key in [
            "reasoning",
            "thinking",
            "reasoning_effort",
            "supports_reasoning",
        ] {
            if let Some(flag) = caps.get(key).and_then(Value::as_bool) {
                if !flag {
                    return Some(ReasoningCapability::none());
                }
                let id = value
                    .get("id")
                    .or_else(|| value.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let inferred = infer_reasoning_capability(id);
                if inferred.is_native() {
                    let mut cap = inferred;
                    if let Some(def) = default_effort {
                        cap.default_level = Some(def);
                    }
                    if let Some(mand) = mandatory {
                        cap.mandatory = mand;
                    }
                    return Some(cap);
                }
                return Some(ReasoningCapability {
                    kind: ReasoningKind::Levels,
                    supported_levels: levels(&["low", "medium", "high"]),
                    default_level: default_effort,
                    mandatory: mandatory.unwrap_or(false),
                    supports_custom_passthrough: false,
                });
            }
        }
    }

    if let Some(params) = value.get("supported_parameters").and_then(Value::as_array) {
        let strings: Vec<&str> = params.iter().filter_map(Value::as_str).collect();
        if !strings.is_empty() {
            let has_reasoning = strings.iter().any(|p| {
                *p == "reasoning"
                    || *p == "include_reasoning"
                    || *p == "reasoning_effort"
                    || *p == "thinking"
            });
            if !has_reasoning {
                return Some(ReasoningCapability::none());
            }
            let id = value
                .get("id")
                .or_else(|| value.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let inferred = infer_reasoning_capability(id);
            if inferred.is_native() {
                let mut cap = inferred;
                if let Some(def) = default_effort {
                    cap.default_level = Some(def);
                }
                if let Some(mand) = mandatory {
                    cap.mandatory = mand;
                }
                return Some(cap);
            }
            let kind =
                if supports_max_tokens == Some(true) && !strings.contains(&"reasoning_effort") {
                    ReasoningKind::Budget
                } else {
                    ReasoningKind::Levels
                };
            let mand = mandatory.unwrap_or(false);
            let mut supported = levels(&["low", "medium", "high"]);
            if !mand {
                supported.insert(0, "none".to_owned());
            }
            return Some(ReasoningCapability {
                kind,
                supported_levels: supported,
                default_level: default_effort,
                mandatory: mand,
                supports_custom_passthrough: false,
            });
        }
    }

    None
}

/// Extract vision support from OpenRouter `architecture.input_modalities` or `capabilities`.
pub fn extract_explicit_vision_support(value: &Value) -> Option<bool> {
    if let Some(flag) = value.get("supports_vision").and_then(Value::as_bool) {
        return Some(flag);
    }
    if let Some(modalities) = value
        .get("architecture")
        .and_then(|a| a.get("input_modalities"))
        .and_then(Value::as_array)
    {
        let has_image = modalities.iter().filter_map(Value::as_str).any(|m| {
            let lower = m.to_ascii_lowercase();
            lower == "image" || lower == "vision"
        });
        return Some(has_image);
    }
    if let Some(caps) = value.get("capabilities") {
        if let Some(arr) = caps.as_array() {
            return Some(
                arr.iter()
                    .filter_map(Value::as_str)
                    .any(|c| c.eq_ignore_ascii_case("vision")),
            );
        }
        if let Some(obj) = caps.as_object() {
            if let Some(flag) = obj.get("vision").and_then(Value::as_bool) {
                return Some(flag);
            }
        }
    }
    None
}

fn extract_string_list(value: Option<&Value>) -> Option<Vec<String>> {
    let arr = value?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(s) = item.as_str() {
            let trimmed = s.trim().to_ascii_lowercase();
            if !trimmed.is_empty() && !out.contains(&trimmed) {
                out.push(trimmed);
            }
        }
    }
    Some(out)
}

/// Apply provider-aware capability resolution and provider-level constraints.
/// Never synthesizes speculative passthrough on unknown models.
pub fn apply_provider_reasoning_policy(
    base_url: &str,
    model_id: &str,
    cap: &mut ReasoningCapability,
) {
    if !cap.is_native() {
        let inferred = infer_reasoning_capability(model_id);
        if inferred.is_native() {
            *cap = inferred;
        }
    }
    cap.supports_custom_passthrough = false;

    let provider = ProviderKind::detect(base_url, model_id);
    let leaf = model_leaf(model_id);
    if provider == ProviderKind::Nvidia && leaf.starts_with("kimi-k3") {
        // NVIDIA NIM rejects `high`/`xhigh`/`max` on kimi-k3* (`Invalid request` 400)
        // while accepting `low` and `medium` with native thinking active.
        cap.kind = ReasoningKind::Levels;
        cap.supported_levels = levels(&["low", "medium"]);
        cap.default_level = Some("medium".to_owned());
        cap.mandatory = true;
        cap.supports_custom_passthrough = false;
    }
}

// ---------------------------------------------------------------------------
// Ollama `/api/show` metadata parsing & bounded in-memory cache
// ---------------------------------------------------------------------------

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
    trimmed.strip_suffix("/v1").unwrap_or(trimmed).to_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_tables_cover_openai_anthropic_gemini_deepseek_glm() {
        let o3 = infer_reasoning_capability("o3");
        assert_eq!(o3.kind, ReasoningKind::Levels);
        assert_eq!(o3.supported_levels, vec!["low", "medium", "high"]);
        assert!(o3.mandatory);

        let gpt51 = infer_reasoning_capability("gpt-5.1-codex");
        assert_eq!(
            gpt51.supported_levels,
            vec!["none", "minimal", "low", "medium", "high", "xhigh"]
        );
        assert!(!gpt51.mandatory);
        assert_eq!(
            resolve_effort_for_capability(Some("xhigh"), &gpt51).as_deref(),
            Some("xhigh")
        );

        let gpt4o = infer_reasoning_capability("gpt-4o");
        assert_eq!(gpt4o.kind, ReasoningKind::None);
        assert!(resolve_effort_for_capability(Some("high"), &gpt4o).is_none());

        let opus46 = infer_reasoning_capability("claude-opus-4-6");
        assert_eq!(
            opus46.supported_levels,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert!(resolve_effort_for_capability(Some("none"), &opus46).is_none());
        assert!(resolve_effort_for_capability(Some("minimal"), &opus46).is_none());
        assert_eq!(
            resolve_effort_for_capability(Some("xhigh"), &opus46).as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            resolve_effort_for_capability(Some("max"), &opus46).as_deref(),
            Some("max")
        );

        let gemini25_pro = infer_reasoning_capability("gemini-2.5-pro");
        assert_eq!(gemini25_pro.kind, ReasoningKind::Budget);
        assert!(gemini25_pro.mandatory);
        assert!(resolve_effort_for_capability(Some("none"), &gemini25_pro).is_none());

        let gemini4 = infer_reasoning_capability("gemini-4-pro");
        assert_eq!(gemini4.kind, ReasoningKind::Levels);
        assert_eq!(
            gemini4.supported_levels,
            vec!["low", "medium", "high", "xhigh"]
        );
        assert!(resolve_effort_for_capability(Some("minimal"), &gemini4).is_none());
        assert_eq!(
            resolve_effort_for_capability(Some("xhigh"), &gemini4).as_deref(),
            Some("xhigh")
        );

        let ds_r1 = infer_reasoning_capability("deepseek-reasoner");
        assert_eq!(ds_r1.kind, ReasoningKind::Toggle);
        assert!(ds_r1.mandatory);
        assert!(resolve_effort_for_capability(Some("none"), &ds_r1).is_none());
        assert_eq!(
            resolve_effort_for_capability(Some("standard"), &ds_r1).as_deref(),
            Some("enabled")
        );

        let glm = infer_reasoning_capability("glm-4.6");
        assert_eq!(glm.kind, ReasoningKind::Toggle);
        assert!(!glm.mandatory);
        assert_eq!(
            resolve_effort_for_capability(Some("none"), &glm).as_deref(),
            Some("disabled")
        );

        let mut kimi_k3_nvidia = infer_reasoning_capability("moonshotai/kimi-k3.1-pro");
        assert_eq!(kimi_k3_nvidia.kind, ReasoningKind::Levels);
        assert_eq!(kimi_k3_nvidia.supported_levels, vec!["low", "high", "max"]);
        assert!(kimi_k3_nvidia.mandatory);
        assert!(infer_vision_support("moonshotai/kimi-k3.1-pro"));

        apply_provider_reasoning_policy(
            "https://integrate.api.nvidia.com/v1",
            "moonshotai/kimi-k3.1-pro",
            &mut kimi_k3_nvidia,
        );
        assert_eq!(kimi_k3_nvidia.supported_levels, vec!["low", "medium"]);
        assert_eq!(kimi_k3_nvidia.default_level.as_deref(), Some("medium"));
        assert!(!kimi_k3_nvidia.supports_custom_passthrough);
        assert_eq!(
            resolve_effort_for_capability(Some("medium"), &kimi_k3_nvidia).as_deref(),
            Some("medium")
        );
        assert!(resolve_effort_for_capability(Some("high"), &kimi_k3_nvidia).is_none());
        assert!(resolve_effort_for_capability(Some("xhigh"), &kimi_k3_nvidia).is_none());

        let mut unknown_custom = ReasoningCapability::none();
        apply_provider_reasoning_policy(
            "https://custom-proxy.example/v1",
            "my-custom-model",
            &mut unknown_custom,
        );
        assert_eq!(unknown_custom.kind, ReasoningKind::None);
        assert!(!unknown_custom.supports_custom_passthrough);
        assert!(resolve_effort_for_capability(Some("xhigh"), &unknown_custom).is_none());
    }
}
