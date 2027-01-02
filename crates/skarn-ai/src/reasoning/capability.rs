//! Core reasoning capability types, provider detection, effort normalization,
//! and model-family inference tables.

use serde::{Deserialize, Serialize};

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
        let parsed = reqwest::Url::parse(base_url.trim()).ok();
        let host = parsed
            .as_ref()
            .and_then(|u| u.host_str())
            .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
            .unwrap_or_default();
        let port = parsed.as_ref().and_then(|u| u.port());
        let path = parsed
            .as_ref()
            .map(|u| u.path().to_ascii_lowercase())
            .unwrap_or_default();
        let is_loopback = matches!(
            host.trim_matches(|c| c == '[' || c == ']'),
            "localhost" | "127.0.0.1" | "::1"
        );
        let host_is = |domain: &str| {
            if host == domain || host.ends_with(&format!(".{domain}")) {
                return true;
            }
            if is_loopback {
                if let Some(first_seg) = path.trim_start_matches('/').split('/').next() {
                    return first_seg == domain || first_seg.ends_with(&format!(".{domain}"));
                }
            }
            false
        };
        let leaf = model_leaf(model_id);

        if host_is("openrouter.ai") {
            return Self::OpenRouter;
        }
        if port == Some(11434)
            || host == "ollama"
            || host.starts_with("ollama.")
            || host_is("ollama.com")
            || (is_loopback && (path == "/ollama" || path.starts_with("/ollama/")))
        {
            return Self::Ollama;
        }
        if host_is("api.anthropic.com") {
            return Self::Anthropic;
        }
        if host_is("generativelanguage.googleapis.com") {
            if path.contains("/openai") {
                return Self::GeminiOpenAi;
            }
            return Self::GeminiNative;
        }
        if path.contains("/v1beta/openai") {
            return Self::GeminiOpenAi;
        }
        if host_is("api.deepseek.com") {
            return Self::DeepSeek;
        }
        if host_is("bigmodel.cn") || host_is("z.ai") {
            return Self::Glm;
        }
        if host_is("nvidia.com") {
            return Self::Nvidia;
        }
        if host_is("api.openai.com") {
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

pub(super) fn levels(items: &[&str]) -> Vec<String> {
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
