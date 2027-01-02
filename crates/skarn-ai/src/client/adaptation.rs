//! Per-provider chat payload adaptation and reasoning-parameter negotiation.

use crate::reasoning::{
    anthropic_thinking_budget, apply_provider_reasoning_policy, gemini_thinking_budget,
    get_cached_ollama_show, infer_reasoning_capability, is_valid_openai_reasoning_effort,
    resolve_effort_for_capability, ProviderKind, ReasoningKind,
};
use crate::types::ChatRequest;

use super::handoff::split_leading_think_blocks;

#[derive(Debug, Clone)]
pub(super) struct PayloadAdaptation {
    provider: ProviderKind,
    is_ollama_native_chat: bool,
    resolved_effort: Option<String>,
    include_reasoning_effort: bool,
    include_openrouter_reasoning: bool,
    include_thinking_toggle: bool,
    include_anthropic_budget: bool,
    include_gemini_thinking_budget: Option<i32>,
    include_gemini_thinking_level: Option<String>,
    include_ollama_think: Option<serde_json::Value>,
    omit_temperature: bool,
    use_max_completion_tokens: bool,
    drop_max_tokens: bool,
    inject_reasoning_content: bool,
    has_max_tokens: bool,
}

impl PayloadAdaptation {
    pub(super) fn for_request(base_url: &str, req: &ChatRequest) -> Self {
        let base_lower = base_url.trim().to_ascii_lowercase();
        let leaf = crate::reasoning::model_leaf(&req.model);
        let provider = ProviderKind::detect(base_url, &req.model);
        let is_ollama_native_chat = provider == ProviderKind::Ollama
            && base_lower.trim_end_matches('/').ends_with("/api/chat");

        let mut cap = if provider == ProviderKind::Ollama {
            get_cached_ollama_show(base_url, &req.model)
                .and_then(|cached| cached.reasoning)
                .unwrap_or_else(|| infer_reasoning_capability(&req.model))
        } else {
            infer_reasoning_capability(&req.model)
        };
        apply_provider_reasoning_policy(base_url, &req.model, &mut cap);

        let resolved_effort = resolve_effort_for_capability(req.reasoning_effort.as_deref(), &cap);

        let is_deepseek = provider == ProviderKind::DeepSeek;
        let is_glm = provider == ProviderKind::Glm;
        let is_kimi_thinking = leaf.starts_with("kimi-k2-thinking")
            || leaf.starts_with("kimi-k2.5")
            || leaf.starts_with("kimi-k3");
        let is_openai_reasoning =
            provider == ProviderKind::OpenAi && cap.kind == ReasoningKind::Levels;

        let active_effort = resolved_effort
            .as_deref()
            .is_some_and(|effort| effort != "none" && effort != "disabled");

        let include_openrouter_reasoning =
            resolved_effort.is_some() && provider == ProviderKind::OpenRouter;
        let include_thinking_toggle = resolved_effort.is_some() && (is_deepseek || is_glm);
        let include_anthropic_budget = provider == ProviderKind::Anthropic
            && cap.kind == ReasoningKind::Budget
            && active_effort;

        let include_gemini_thinking_budget =
            if provider == ProviderKind::GeminiNative && cap.kind == ReasoningKind::Budget {
                resolved_effort.as_deref().map(gemini_thinking_budget)
            } else {
                None
            };
        let include_gemini_thinking_level =
            if provider == ProviderKind::GeminiNative && cap.kind == ReasoningKind::Levels {
                resolved_effort.clone().filter(|e| e != "none")
            } else {
                None
            };

        let include_ollama_think = if is_ollama_native_chat {
            resolved_effort.as_deref().map(|eff| {
                if eff == "none" || eff == "disabled" {
                    serde_json::Value::Bool(false)
                } else if eff == "enabled" {
                    serde_json::Value::Bool(true)
                } else {
                    serde_json::Value::String(eff.to_owned())
                }
            })
        } else {
            None
        };

        let include_reasoning_effort = resolved_effort
            .as_deref()
            .is_some_and(is_valid_openai_reasoning_effort)
            && cap.kind != ReasoningKind::Toggle
            && !include_openrouter_reasoning
            && !include_thinking_toggle
            && !include_anthropic_budget
            && include_gemini_thinking_budget.is_none()
            && include_gemini_thinking_level.is_none()
            && include_ollama_think.is_none()
            && provider != ProviderKind::GeminiNative;

        Self {
            provider,
            is_ollama_native_chat,
            resolved_effort,
            include_reasoning_effort,
            include_openrouter_reasoning,
            include_thinking_toggle,
            include_anthropic_budget,
            include_gemini_thinking_budget,
            include_gemini_thinking_level,
            include_ollama_think,
            omit_temperature: is_openai_reasoning
                || (provider == ProviderKind::Anthropic && active_effort),
            use_max_completion_tokens: is_openai_reasoning && req.max_tokens.is_some(),
            drop_max_tokens: false,
            inject_reasoning_content: is_deepseek || is_glm || is_kimi_thinking,
            has_max_tokens: req.max_tokens.is_some(),
        }
    }

    pub(super) fn is_passthrough(&self, req: &ChatRequest) -> bool {
        let needs_image_transform = matches!(
            self.provider,
            ProviderKind::Anthropic | ProviderKind::GeminiNative
        ) || self.is_ollama_native_chat;
        let has_images = req.messages.iter().any(|m| !m.images.is_empty());
        if needs_image_transform && has_images {
            return false;
        }
        let effort_matches = match (&req.reasoning_effort, &self.resolved_effort) {
            (None, None) => !self.include_reasoning_effort,
            (Some(raw), Some(res)) => {
                self.include_reasoning_effort && raw == res && is_valid_openai_reasoning_effort(res)
            }
            _ => false,
        };
        effort_matches
            && !self.include_openrouter_reasoning
            && !self.include_thinking_toggle
            && !self.include_anthropic_budget
            && self.include_gemini_thinking_budget.is_none()
            && self.include_gemini_thinking_level.is_none()
            && self.include_ollama_think.is_none()
            && !self.omit_temperature
            && !self.use_max_completion_tokens
            && !self.drop_max_tokens
            && !self.inject_reasoning_content
    }

    pub(super) fn adapt_on_rejection(&mut self, message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        let status = super::errors::extract_http_status_str(message);
        if matches!(status, Some(s) if s != 400 && s != 422) {
            return false;
        }
        let is_rejection = matches!(status, Some(400 | 422))
            || lower.contains("unknown")
            || lower.contains("unsupported")
            || lower.contains("unrecognized")
            || lower.contains("not allowed")
            || lower.contains("not permitted")
            || lower.contains("does not support")
            || lower.contains("extra_forbidden");
        if !is_rejection {
            return false;
        }

        if self.include_reasoning_effort && lower.contains("reasoning_effort") {
            self.include_reasoning_effort = false;
            return true;
        }
        if self.include_openrouter_reasoning && lower.contains("reasoning") {
            self.include_openrouter_reasoning = false;
            return true;
        }
        if (self.include_thinking_toggle || self.include_anthropic_budget)
            && lower.contains("thinking")
        {
            self.include_thinking_toggle = false;
            self.include_anthropic_budget = false;
            return true;
        }
        if !self.drop_max_tokens
            && !self.use_max_completion_tokens
            && self.has_max_tokens
            && lower.contains("max_tokens")
        {
            self.use_max_completion_tokens = true;
            return true;
        }
        if !self.drop_max_tokens
            && self.use_max_completion_tokens
            && lower.contains("max_completion_tokens")
        {
            self.drop_max_tokens = true;
            return true;
        }
        if !self.omit_temperature && lower.contains("temperature") {
            self.omit_temperature = true;
            return true;
        }
        // Some gateways (e.g. NVIDIA NIM `{"message":"Invalid request","type":"Bad Request","code":400}`)
        // omit the rejected parameter name in 400/422 errors; strip active reasoning parameters safely.
        let non_reasoning_failure = lower.contains("not found")
            || lower.contains("bad model")
            || lower.contains("unknown model")
            || lower.contains("invalid model")
            || lower.contains("context length")
            || lower.contains("context_length")
            || lower.contains("maximum context")
            || lower.contains("tool_calls");
        if !non_reasoning_failure {
            if self.include_reasoning_effort {
                self.include_reasoning_effort = false;
                return true;
            }
            if self.include_openrouter_reasoning {
                self.include_openrouter_reasoning = false;
                return true;
            }
            if self.include_thinking_toggle || self.include_anthropic_budget {
                self.include_thinking_toggle = false;
                self.include_anthropic_budget = false;
                return true;
            }
        }
        false
    }
}

pub(super) fn build_chat_payload(
    req: &ChatRequest,
    adapt: &PayloadAdaptation,
) -> serde_json::Value {
    let mut val = serde_json::to_value(req).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = val.as_object_mut() {
        // Preserve f32's crisp Ryū formatting (e.g. `0.7` instead of `0.699999988079071`).
        if !adapt.omit_temperature {
            if let Ok(temp_json) = serde_json::to_string(&req.temperature) {
                if let Ok(temp_val) = serde_json::from_str::<serde_json::Value>(&temp_json) {
                    obj.insert("temperature".into(), temp_val);
                }
            }
        }
        if adapt.include_reasoning_effort {
            if let Some(ref eff) = adapt.resolved_effort {
                if is_valid_openai_reasoning_effort(eff) {
                    obj.insert(
                        "reasoning_effort".into(),
                        serde_json::Value::String(eff.clone()),
                    );
                } else {
                    obj.remove("reasoning_effort");
                }
            } else {
                obj.remove("reasoning_effort");
            }
        } else {
            obj.remove("reasoning_effort");
        }
        if adapt.include_openrouter_reasoning {
            if let Some(eff) = adapt.resolved_effort.as_deref() {
                let reasoning_val = if eff == "none" || eff == "disabled" {
                    serde_json::json!({ "enabled": false })
                } else if eff == "enabled" {
                    serde_json::json!({ "enabled": true })
                } else {
                    serde_json::json!({ "effort": eff })
                };
                obj.insert("reasoning".into(), reasoning_val);
            }
        }
        if adapt.include_thinking_toggle {
            if let Some(eff) = adapt.resolved_effort.as_deref() {
                let mode = if eff == "none" || eff == "disabled" {
                    "disabled"
                } else {
                    "enabled"
                };
                obj.insert("thinking".into(), serde_json::json!({ "type": mode }));
            }
        }
        if adapt.include_anthropic_budget {
            if let Some(eff) = adapt.resolved_effort.as_deref() {
                let budget_tokens = anthropic_thinking_budget(eff);
                obj.insert(
                    "thinking".into(),
                    serde_json::json!({ "type": "enabled", "budget_tokens": budget_tokens }),
                );
            }
        }
        if let Some(budget) = adapt.include_gemini_thinking_budget {
            obj.insert(
                "generationConfig".into(),
                serde_json::json!({ "thinkingConfig": { "thinkingBudget": budget } }),
            );
        } else if let Some(ref level) = adapt.include_gemini_thinking_level {
            obj.insert(
                "generationConfig".into(),
                serde_json::json!({ "thinkingConfig": { "thinkingLevel": level } }),
            );
        }
        if let Some(ref think_val) = adapt.include_ollama_think {
            obj.insert("think".into(), think_val.clone());
        }
        if adapt.omit_temperature {
            obj.remove("temperature");
        }
        if adapt.drop_max_tokens {
            obj.remove("max_tokens");
        } else if adapt.use_max_completion_tokens {
            if let Some(max_tok) = obj.remove("max_tokens") {
                obj.insert("max_completion_tokens".into(), max_tok);
            }
        }
        if let Some(messages) = obj.get_mut("messages").and_then(|m| m.as_array_mut()) {
            for (idx, msg_val) in messages.iter_mut().enumerate() {
                let Some(msg_obj) = msg_val.as_object_mut() else {
                    continue;
                };
                if let Some(src_msg) = req.messages.get(idx) {
                    if !src_msg.images.is_empty() {
                        match adapt.provider {
                            ProviderKind::Anthropic => {
                                let mut parts = Vec::with_capacity(src_msg.images.len() + 1);
                                if !src_msg.content.is_empty() {
                                    parts.push(serde_json::json!({
                                        "type": "text",
                                        "text": src_msg.content,
                                    }));
                                }
                                for img in &src_msg.images {
                                    parts.push(serde_json::json!({
                                        "type": "image",
                                        "source": {
                                            "type": "base64",
                                            "media_type": img.mime_type,
                                            "data": img.data_base64,
                                        }
                                    }));
                                }
                                msg_obj.insert("content".into(), serde_json::Value::Array(parts));
                            }
                            ProviderKind::GeminiNative => {
                                let mut parts = Vec::with_capacity(src_msg.images.len() + 1);
                                if !src_msg.content.is_empty() {
                                    parts.push(serde_json::json!({ "text": src_msg.content }));
                                }
                                for img in &src_msg.images {
                                    parts.push(serde_json::json!({
                                        "inline_data": {
                                            "mime_type": img.mime_type,
                                            "data": img.data_base64,
                                        }
                                    }));
                                }
                                msg_obj.insert("content".into(), serde_json::Value::Array(parts));
                            }
                            ProviderKind::Ollama if adapt.is_ollama_native_chat => {
                                let raw_images: Vec<serde_json::Value> = src_msg
                                    .images
                                    .iter()
                                    .map(|img| serde_json::Value::String(img.data_base64.clone()))
                                    .collect();
                                msg_obj.insert(
                                    "content".into(),
                                    serde_json::Value::String(src_msg.content.clone()),
                                );
                                msg_obj
                                    .insert("images".into(), serde_json::Value::Array(raw_images));
                            }
                            _ => {}
                        }
                    }
                }
                if adapt.inject_reasoning_content {
                    let is_assistant =
                        msg_obj.get("role").and_then(|r| r.as_str()) == Some("assistant");
                    let has_tool_calls = msg_obj
                        .get("tool_calls")
                        .and_then(|tc| tc.as_array())
                        .is_some_and(|arr| !arr.is_empty());
                    if !is_assistant || !has_tool_calls {
                        continue;
                    }
                    let existing = msg_obj
                        .get("content")
                        .and_then(|c| c.as_str())
                        .unwrap_or("")
                        .to_owned();
                    let (thought, visible) = split_leading_think_blocks(&existing);
                    msg_obj.insert(
                        "reasoning_content".into(),
                        serde_json::Value::String(thought),
                    );
                    msg_obj.insert("content".into(), serde_json::Value::String(visible));
                }
            }
        }
    }
    val
}
