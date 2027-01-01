//! Provider metadata discovery and policy overrides for reasoning and vision capabilities.

use serde_json::Value;

use super::capability::{
    infer_reasoning_capability, levels, model_leaf, ProviderKind, ReasoningCapability,
    ReasoningKind,
};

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

pub(super) fn extract_string_list(value: Option<&Value>) -> Option<Vec<String>> {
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
