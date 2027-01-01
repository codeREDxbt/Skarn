//! Wire deserialization types and lenient model-catalog policy resolution.

use serde::Deserialize;

use crate::chat_types::ToolCall;
use crate::model_catalog::{apply_catalog_resolution, classify_model_category};
use crate::reasoning::{
    apply_provider_reasoning_policy, extract_explicit_reasoning_capability,
    extract_explicit_vision_support, infer_reasoning_capability, infer_vision_support,
};
use crate::types::{
    extract_explicit_tool_capability, Model, ModelCategory, ToolCapability, ToolSupportStatus,
};

/// Apply 3-tier model capability & category resolution (honoring explicit
/// live metadata first, then bundled offline catalog rules). Unverified chat
/// models remain [`ToolCapability::Unknown`] / [`ToolSupportStatus::Unverified`].
pub fn apply_model_policy(base_url: &str, model: &mut Model) {
    apply_catalog_resolution(base_url, model);
    apply_provider_reasoning_policy(base_url, &model.id, &mut model.reasoning_capability);
    if !model.supports_vision && model.model_category == ModelCategory::Chat {
        model.supports_vision = infer_vision_support(&model.id);
    }
}

/// Apply [`apply_model_policy`] across a discovered catalog.
pub fn apply_catalog_policy(base_url: &str, models: &mut [Model]) {
    for model in models {
        apply_model_policy(base_url, model);
    }
}

#[derive(Debug, Deserialize)]
struct ModelsResponse {
    #[serde(default, alias = "models")]
    data: Vec<Model>,
}

/// Lenient multi-format parser for model catalogs.
pub fn parse_models_from_json(text: &str) -> Vec<Model> {
    // 1. Try ModelsResponse ({ data: [...] } or { models: [...] })
    if let Ok(resp) = serde_json::from_str::<ModelsResponse>(text) {
        if !resp.data.is_empty() {
            return resp.data;
        }
    }
    // 2. Try raw array of Model
    if let Ok(list) = serde_json::from_str::<Vec<Model>>(text) {
        if !list.is_empty() {
            return list;
        }
    }
    // 3. Fallback: inspect arbitrary JSON Value
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        let items_opt = v.as_array().or_else(|| {
            v.get("data")
                .and_then(|d| d.as_array())
                .or_else(|| v.get("models").and_then(|m| m.as_array()))
        });

        if let Some(items) = items_opt {
            let mut result = Vec::new();
            for item in items {
                let id = item
                    .get("id")
                    .or_else(|| item.get("name"))
                    .or_else(|| item.get("model"))
                    .and_then(|v| v.as_str());
                if let Some(id_str) = id {
                    let id_str = id_str.trim();
                    if id_str.is_empty() {
                        continue;
                    }
                    let display_name = item
                        .get("display_name")
                        .or_else(|| item.get("displayName"))
                        .or_else(|| item.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or(id_str)
                        .trim();

                    let context_window = item
                        .get("context_window")
                        .or_else(|| item.get("context_length"))
                        .or_else(|| item.get("max_context_length"))
                        .and_then(|v| v.as_u64())
                        .and_then(|v| u32::try_from(v).ok())
                        .filter(|&v| v > 0);

                    let family = if id_str.contains("claude") {
                        "claude".to_string()
                    } else if id_str.contains("gpt")
                        || id_str.contains("o1")
                        || id_str.contains("o3")
                    {
                        "gpt".to_string()
                    } else if id_str.contains("deepseek") {
                        "deepseek".to_string()
                    } else if id_str.contains("glm") {
                        "glm".to_string()
                    } else if id_str.contains("llama") {
                        "llama".to_string()
                    } else {
                        "default".to_string()
                    };

                    let model_category = classify_model_category(id_str, Some(item));
                    let mut tool_capability =
                        extract_explicit_tool_capability(item).unwrap_or(ToolCapability::Unknown);
                    if model_category != ModelCategory::Chat {
                        tool_capability = ToolCapability::Unsupported;
                    }
                    let tool_support_status =
                        ToolSupportStatus::from_tool_capability(tool_capability);
                    let reasoning_capability = extract_explicit_reasoning_capability(item)
                        .unwrap_or_else(|| infer_reasoning_capability(id_str));
                    let supports_vision = extract_explicit_vision_support(item)
                        .unwrap_or_else(|| infer_vision_support(id_str));
                    let available = item
                        .get("available")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(true);

                    result.push(Model {
                        id: id_str.to_string(),
                        display_name: if display_name.is_empty() {
                            id_str.to_string()
                        } else {
                            display_name.to_string()
                        },
                        context_window,
                        price_per_1k_input: 0.0,
                        price_per_1k_output: 0.0,
                        supports_streaming: true,
                        tool_capability,
                        tool_support_status,
                        model_category,
                        reasoning_capability,
                        supports_vision,
                        available,
                        family,
                    });
                }
            }
            return result;
        }
    }
    Vec::new()
}

/// One streamed chat chunk (OpenAI-compatible shape).
#[derive(Debug, Deserialize)]
pub(super) struct ChatChunk {
    #[serde(default)]
    pub(super) choices: Vec<ChunkChoice>,
    #[serde(default)]
    pub(super) usage: Option<Usage>,
}

/// One non-streaming completion reply (ghost text, ARCHITECTURE.md §10.6).
#[derive(Debug, Deserialize)]
pub(super) struct CompletionResponse {
    #[serde(default)]
    pub(super) choices: Vec<CompletionChoice>,
}

#[derive(Debug, Deserialize)]
pub(super) struct CompletionChoice {
    #[serde(default)]
    pub(super) message: Option<CompletionMessage>,
}

#[derive(Debug, Deserialize)]
pub(super) struct CompletionMessage {
    #[serde(default)]
    pub(super) content: Option<String>,
    /// Complete tool calls on a non-streaming assistant message
    /// (ARCHITECTURE.md §17.6) — parsed by [`ToolCall`]'s tolerant
    /// deserializer in the OpenAI nested shape.
    #[serde(default)]
    pub(super) tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ChunkChoice {
    #[serde(default)]
    pub(super) delta: Option<ChunkDelta>,
    #[serde(default)]
    pub(super) text: Option<String>,
    #[serde(default)]
    pub(super) message: Option<CompletionMessage>,
    #[serde(default)]
    pub(super) finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReasoningDetail {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    summary: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ChunkDelta {
    #[serde(default)]
    pub(super) content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    thought: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    reasoning_details: Option<Vec<ReasoningDetail>>,
    #[serde(default)]
    pub(super) text: Option<String>,
    /// Streaming tool-call fragments (the OpenAI `delta.tool_calls[]`
    /// array) — emitted as [`ChatEvent::ToolCallDelta`] for the caller's
    /// [`crate::ToolCallAccumulator`] to reassemble.
    #[serde(default)]
    pub(super) tool_calls: Option<Vec<ToolCallFragment>>,
}

impl ChunkDelta {
    pub(super) fn reasoning_text(&self) -> Option<String> {
        for candidate in [
            self.reasoning_content.as_deref(),
            self.reasoning.as_deref(),
            self.thought.as_deref(),
            self.thinking.as_deref(),
        ] {
            if let Some(text) = candidate.filter(|s| !s.is_empty()) {
                return Some(text.to_owned());
            }
        }
        if let Some(details) = self.reasoning_details.as_deref() {
            let mut combined = String::new();
            for item in details {
                if let Some(piece) = item
                    .text
                    .as_deref()
                    .or(item.summary.as_deref())
                    .filter(|s| !s.is_empty())
                {
                    combined.push_str(piece);
                }
            }
            if !combined.is_empty() {
                return Some(combined);
            }
        }
        None
    }
}

/// One `delta.tool_calls[]` fragment: `{index?, id?, function:{name?,
/// arguments?}}`. Every field may be absent — the gateway sends the id
/// and name on the first fragment of a call and the arguments across
/// many. An absent `index` (single-call gateway quirk) resolves to 0.
#[derive(Debug, Deserialize)]
pub(super) struct ToolCallFragment {
    #[serde(default)]
    pub(super) index: Option<usize>,
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default)]
    pub(super) function: Option<FragmentFunction>,
}

#[derive(Debug, Deserialize)]
pub(super) struct FragmentFunction {
    #[serde(default)]
    pub(super) name: Option<String>,
    #[serde(default, deserialize_with = "tolerant_opt_arguments")]
    pub(super) arguments: Option<String>,
}

fn tolerant_opt_arguments<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(
        match Option::<serde_json::Value>::deserialize(deserializer)? {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) => Some(text),
            Some(other) => Some(other.to_string()),
        },
    )
}

/// Usage block on the final chunk. Absent → chars/4 estimate (RISKS.md §3).
#[derive(Debug, Clone, Deserialize)]
pub(super) struct UsageDetails {
    #[serde(default)]
    pub(super) cached_tokens: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct Usage {
    #[serde(default, alias = "input_tokens")]
    pub(super) prompt_tokens: Option<u32>,
    #[serde(default, alias = "output_tokens")]
    pub(super) completion_tokens: Option<u32>,
    #[serde(default, alias = "cache_read_input_tokens")]
    pub(super) cache_read_tokens: Option<u32>,
    #[serde(default)]
    pub(super) prompt_tokens_details: Option<UsageDetails>,
    #[serde(default, alias = "cost")]
    pub(super) cost_usd: Option<f64>,
}
