//! Gateway model metadata, capability enums, and pricing math.

use serde::{Deserialize, Serialize};

use crate::reasoning::{
    extract_explicit_reasoning_capability, extract_explicit_vision_support,
    infer_reasoning_capability, infer_vision_support, ReasoningCapability,
};

/// Identifier of a model on the gateway (e.g. `"claude-opus-5-5"`).
pub type ModelId = String;

/// Authoritative tri-state tool-calling capability for a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCapability {
    Supported,
    Unsupported,
    #[default]
    Unknown,
}

impl ToolCapability {
    /// Convert an explicit boolean capability flag into [`ToolCapability`].
    pub fn from_bool(supported: bool) -> Self {
        if supported {
            Self::Supported
        } else {
            Self::Unsupported
        }
    }

    pub fn is_supported(self) -> bool {
        matches!(self, Self::Supported)
    }

    pub fn is_unsupported(self) -> bool {
        matches!(self, Self::Unsupported)
    }

    pub fn is_unknown(self) -> bool {
        matches!(self, Self::Unknown)
    }
}

/// 3-tier tool support resolution status (Card M1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSupportStatus {
    Verified,
    Unsupported,
    #[default]
    Unverified,
}

impl ToolSupportStatus {
    pub fn from_tool_capability(cap: ToolCapability) -> Self {
        match cap {
            ToolCapability::Supported => Self::Verified,
            ToolCapability::Unsupported => Self::Unsupported,
            ToolCapability::Unknown => Self::Unverified,
        }
    }
}

/// Coarse model category/modality for filtering non-chat models out of agent/chat pickers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelCategory {
    #[default]
    Chat,
    Embedding,
    Safety,
    Translation,
    Media,
    Other,
}

fn deserialize_lenient_opt_u32<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<serde_json::Value>::deserialize(deserializer)?;
    let parsed = match opt {
        Some(serde_json::Value::Number(n)) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
        Some(serde_json::Value::String(s)) => s.trim().parse::<u32>().ok(),
        _ => None,
    };
    Ok(parsed.filter(|&v| v > 0))
}

fn deserialize_lenient_f64<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<serde_json::Value>::deserialize(deserializer)?;
    match opt {
        Some(serde_json::Value::Number(n)) => {
            Ok(n.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0))
        }
        Some(serde_json::Value::String(s)) => Ok(s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)),
        _ => Ok(0.0),
    }
}

/// A model offered by the gateway (`GET /v1/models`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Model {
    pub id: ModelId,
    /// Human-facing name. Falls back to `id` when the gateway omits it.
    pub display_name: String,
    /// Maximum context length in tokens, if reported by the provider or catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// USD per 1k input tokens.
    pub price_per_1k_input: f64,
    /// USD per 1k output tokens.
    pub price_per_1k_output: f64,
    pub supports_streaming: bool,
    /// Authoritative tri-state tool-calling capability (`Unknown` when absent).
    pub tool_capability: ToolCapability,
    /// 3-tier tool support status (`Verified`, `Unsupported`, `Unverified`).
    #[serde(default)]
    pub tool_support_status: ToolSupportStatus,
    /// Coarse model modality/category (`Chat`, `Embedding`, `Safety`, `Translation`, `Media`, `Other`).
    #[serde(default)]
    pub model_category: ModelCategory,
    /// Structured native thinking/reasoning capability.
    #[serde(default)]
    pub reasoning_capability: ReasoningCapability,
    /// Whether the model accepts multimodal image inputs.
    #[serde(default)]
    pub supports_vision: bool,
    /// Whether the model is active and available for selection (`false` for retired/410 models).
    #[serde(default = "default_true")]
    pub available: bool,
    /// Model family: "claude" / "gpt" / "kimi" / "glm" / ...
    pub family: String,
}

impl Model {
    /// Read-only helper: true only when tool calling is confirmed supported.
    pub fn supports_tools(&self) -> bool {
        self.tool_capability.is_supported()
    }

    /// Read-only helper: true only when native thinking/reasoning is supported.
    pub fn supports_reasoning(&self) -> bool {
        self.reasoning_capability.is_native()
    }

    /// Read-only helper: true when the model is active and supports streaming.
    pub fn is_available(&self) -> bool {
        self.available && self.supports_streaming
    }
}

#[derive(Deserialize)]
struct RawModel {
    #[serde(default, alias = "model")]
    id: ModelId,
    #[serde(default, alias = "name", alias = "displayName")]
    display_name: String,
    #[serde(
        default,
        alias = "context_length",
        alias = "contextWindow",
        alias = "max_context_length",
        deserialize_with = "deserialize_lenient_opt_u32"
    )]
    context_window: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_lenient_f64")]
    price_per_1k_input: f64,
    #[serde(default, deserialize_with = "deserialize_lenient_f64")]
    price_per_1k_output: f64,
    #[serde(default = "default_true")]
    supports_streaming: bool,
    #[serde(default)]
    tool_capability: Option<ToolCapability>,
    #[serde(default)]
    tool_support_status: Option<ToolSupportStatus>,
    #[serde(default)]
    model_category: Option<ModelCategory>,
    #[serde(default)]
    supports_tools: Option<bool>,
    #[serde(default)]
    tool_calling: Option<bool>,
    #[serde(default)]
    function_calling: Option<bool>,
    #[serde(default)]
    supports_vision: Option<bool>,
    #[serde(default = "default_true")]
    available: bool,
    #[serde(default)]
    family: String,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

pub(crate) fn extract_explicit_tool_capability(
    value: &serde_json::Value,
) -> Option<ToolCapability> {
    if let Some(cap) = value
        .get("tool_capability")
        .and_then(|v| serde_json::from_value::<ToolCapability>(v.clone()).ok())
    {
        return Some(cap);
    }
    for key in ["supports_tools", "tool_calling", "function_calling"] {
        if let Some(flag) = value.get(key).and_then(serde_json::Value::as_bool) {
            return Some(ToolCapability::from_bool(flag));
        }
    }
    if let Some(caps) = value
        .get("capabilities")
        .and_then(serde_json::Value::as_object)
    {
        for key in [
            "tools",
            "tool_calling",
            "function_calling",
            "supports_tools",
        ] {
            if let Some(flag) = caps.get(key).and_then(serde_json::Value::as_bool) {
                return Some(ToolCapability::from_bool(flag));
            }
        }
    }
    if let Some(caps) = value
        .get("capabilities")
        .and_then(serde_json::Value::as_array)
    {
        if caps
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(|c| c.eq_ignore_ascii_case("tools"))
        {
            return Some(ToolCapability::Supported);
        }
    }
    if let Some(params) = value
        .get("supported_parameters")
        .and_then(serde_json::Value::as_array)
    {
        let strings: Vec<&str> = params
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        if !strings.is_empty() {
            let has_tools = strings
                .iter()
                .any(|p| *p == "tools" || *p == "tool_choice" || *p == "functions");
            return Some(ToolCapability::from_bool(has_tools));
        }
    }
    None
}

impl<'de> Deserialize<'de> for Model {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = RawModel::deserialize(deserializer)?;
        let mut full_map = raw.extra;
        full_map.insert("id".to_owned(), serde_json::Value::String(raw.id.clone()));
        let full_value = serde_json::Value::Object(full_map);

        let mut tool_capability = raw.tool_capability;
        if tool_capability.is_none() {
            tool_capability = raw
                .supports_tools
                .or(raw.tool_calling)
                .or(raw.function_calling)
                .map(ToolCapability::from_bool);
        }
        if tool_capability.is_none() {
            tool_capability = extract_explicit_tool_capability(&full_value);
        }

        let resolved_category = raw.model_category.unwrap_or_else(|| {
            crate::model_catalog::classify_model_category(&raw.id, Some(&full_value))
        });

        let mut resolved_tool_cap = tool_capability.unwrap_or(ToolCapability::Unknown);
        let mut resolved_status = raw
            .tool_support_status
            .unwrap_or_else(|| ToolSupportStatus::from_tool_capability(resolved_tool_cap));
        if resolved_category != ModelCategory::Chat {
            resolved_tool_cap = ToolCapability::Unsupported;
            resolved_status = ToolSupportStatus::Unsupported;
        }

        let resolved_reasoning = extract_explicit_reasoning_capability(&full_value)
            .unwrap_or_else(|| infer_reasoning_capability(&raw.id));
        let resolved_vision = raw
            .supports_vision
            .or_else(|| extract_explicit_vision_support(&full_value))
            .unwrap_or_else(|| infer_vision_support(&raw.id));

        let display_name = if raw.display_name.trim().is_empty() {
            raw.id.clone()
        } else {
            raw.display_name
        };

        Ok(Model {
            id: raw.id,
            display_name,
            context_window: raw.context_window,
            price_per_1k_input: raw.price_per_1k_input,
            price_per_1k_output: raw.price_per_1k_output,
            supports_streaming: raw.supports_streaming,
            tool_capability: resolved_tool_cap,
            tool_support_status: resolved_status,
            model_category: resolved_category,
            reasoning_capability: resolved_reasoning,
            supports_vision: resolved_vision,
            available: raw.available,
            family: raw.family,
        })
    }
}

fn default_true() -> bool {
    true
}

/// USD cost of one completion, from a model's price table
/// (ARCHITECTURE.md §6.6). The cost meter sums these over a session.
pub fn compute_cost_usd(model: &Model, prompt_tokens: u32, completion_tokens: u32) -> f64 {
    (f64::from(prompt_tokens) * model.price_per_1k_input
        + f64::from(completion_tokens) * model.price_per_1k_output)
        / 1000.0
}
