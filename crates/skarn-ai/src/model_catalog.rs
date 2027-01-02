//! Bundled offline model capability & category catalog (Card M1).
//!
//! Zero external network fetches: classifies non-chat models (`Embedding`,
//! `Safety`, `Translation`, `Media`, `Other`) and resolves 3-tier tool
//! capability status (`Verified`, `Unsupported`, `Unverified`) while always
//! honoring explicit live provider metadata first.

use serde_json::Value;

use crate::reasoning::model_leaf;
use crate::types::{Model, ModelCategory, ToolCapability, ToolSupportStatus};

/// Output of the 3-tier offline + live capability resolver for one model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogResolution {
    pub model_category: ModelCategory,
    pub tool_support_status: ToolSupportStatus,
    pub known_context_window: Option<u32>,
}

/// Derive a canonical provider id (`"anthropic"`, `"openai"`, `"ollama"`,
/// `"deepseek"`, `"openrouter"`, `"glm"`, or `"custom"`) from a gateway base URL.
pub fn infer_provider_id(base_url: &str) -> &'static str {
    let lower = base_url.trim().to_ascii_lowercase();
    if lower.contains("openrouter.ai") {
        "openrouter"
    } else if lower.contains("11434") || lower.contains("ollama") {
        "ollama"
    } else if lower.contains("api.anthropic.com") {
        "anthropic"
    } else if lower.contains("api.deepseek.com") {
        "deepseek"
    } else if lower.contains("bigmodel.cn") || lower.contains("z.ai") {
        "glm"
    } else if lower.contains("api.openai.com") {
        "openai"
    } else {
        "custom"
    }
}

/// Normalize a model id leaf for family matching (strip org prefix and `:tag`/`:tier` suffix).
fn normalized_base_name(model_id: &str) -> String {
    let leaf = model_leaf(model_id);
    leaf.split(':').next().unwrap_or(leaf.as_str()).to_owned()
}

/// True when `haystack` contains `token` separated by non-alphanumeric boundaries
/// (or at start/end), avoiding false positives like `"clip"` inside `"eclipse"`.
fn has_token(haystack: &str, token: &str) -> bool {
    if haystack == token {
        return true;
    }
    let bytes = haystack.as_bytes();
    let t_bytes = token.as_bytes();
    if t_bytes.is_empty() || bytes.len() < t_bytes.len() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(token) {
        let abs = start + pos;
        let end = abs + t_bytes.len();
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Classify a model's modality/category using optional live metadata and ID patterns.
pub fn classify_model_category(model_id: &str, raw_meta: Option<&Value>) -> ModelCategory {
    if let Some(meta) = raw_meta {
        if let Some(cat) = classify_from_raw_metadata(meta) {
            return cat;
        }
    }

    let lower = model_id.trim().to_ascii_lowercase();
    let base = normalized_base_name(model_id);
    if base.is_empty() {
        return ModelCategory::Chat;
    }

    // 1. Embeddings & rerankers
    if lower.contains("embed")
        || lower.contains("rerank")
        || base.starts_with("bge-")
        || base.starts_with("e5-")
    {
        return ModelCategory::Embedding;
    }

    // 2. Safety, guardrails & content moderation
    if lower.contains("nemoguard")
        || lower.contains("safety-guard")
        || lower.contains("content-safety")
        || lower.contains("moderation")
        || lower.contains("llama-guard")
        || lower.contains("llamaguard")
        || lower.contains("shieldgemma")
        || lower.contains("granite-guardian")
    {
        return ModelCategory::Safety;
    }

    // 3. Dedicated translation models
    if lower.contains("riva-translate")
        || has_token(&base, "translate")
        || has_token(&base, "translation")
        || base.starts_with("translategemma")
        || base.starts_with("nllb")
        || base.starts_with("madlad")
    {
        return ModelCategory::Translation;
    }

    // 4. Non-chat media models (vision encoders, speech/ASR, TTS, image/video diffusion)
    if lower.contains("nvclip")
        || has_token(&base, "clip")
        || has_token(&base, "siglip")
        || lower.contains("whisper")
        || has_token(&base, "tts")
        || has_token(&base, "asr")
        || lower.contains("transcribe")
        || lower.contains("diffusion")
        || lower.contains("stable-diffusion")
        || lower.contains("sdxl")
        || has_token(&base, "flux")
        || lower.contains("dall-e")
        || base.starts_with("imagen")
        || base.starts_with("sora")
        || base.starts_with("veo")
        || base.starts_with("parakeet")
        || lower.contains("video-detector")
        || base.starts_with("canary")
    {
        return ModelCategory::Media;
    }

    // 5. Calibration / classifiers / detectors / base completion / NER / PII non-chat utility models
    if lower.contains("calibration")
        || lower.contains("-detector")
        || has_token(&base, "detector")
        || has_token(&base, "classifier")
        || has_token(&base, "reward")
        || lower.contains("starcoder")
        || lower.contains("santacoder")
        || lower.contains("gliner")
        || lower.contains("-pii")
        || has_token(&base, "pii")
        || lower.contains("-ner")
        || has_token(&base, "ner")
        || (base.starts_with("codellama-") && has_token(&base, "base"))
    {
        return ModelCategory::Other;
    }

    ModelCategory::Chat
}

fn classify_from_raw_metadata(meta: &Value) -> Option<ModelCategory> {
    // Ollama capabilities array (e.g. ["embedding"])
    if let Some(caps) = meta.get("capabilities").and_then(Value::as_array) {
        let strs: Vec<String> = caps
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();
        if strs.iter().any(|c| c == "embedding" || c == "embeddings")
            && !strs
                .iter()
                .any(|c| c == "completion" || c == "chat" || c == "tools")
        {
            return Some(ModelCategory::Embedding);
        }
    }

    // OpenRouter architecture.output_modalities / architecture.modality
    if let Some(arch) = meta.get("architecture").and_then(Value::as_object) {
        if let Some(outputs) = arch.get("output_modalities").and_then(Value::as_array) {
            let outs: Vec<String> = outputs
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect();
            if !outs.is_empty() && !outs.iter().any(|m| m == "text") {
                if outs.iter().any(|m| m.contains("embed")) {
                    return Some(ModelCategory::Embedding);
                }
                if outs
                    .iter()
                    .any(|m| m == "image" || m == "audio" || m == "video")
                {
                    return Some(ModelCategory::Media);
                }
                return Some(ModelCategory::Other);
            }
        }
        if let Some(modality) = arch.get("modality").and_then(Value::as_str) {
            let m = modality.trim().to_ascii_lowercase();
            if m.contains("->embedding") || m == "embedding" {
                return Some(ModelCategory::Embedding);
            }
            if m.ends_with("->image") || m.ends_with("->audio") || m.ends_with("->video") {
                return Some(ModelCategory::Media);
            }
        }
    }

    // Generic type / model_type / pipeline_tag hints
    for key in ["model_type", "pipeline_tag", "type"] {
        if let Some(val) = meta.get(key).and_then(Value::as_str) {
            let v = val.trim().to_ascii_lowercase();
            if v == "embedding" || v == "embeddings" || v == "feature-extraction" || v == "rerank" {
                return Some(ModelCategory::Embedding);
            }
            if v == "moderation" || v == "safety" {
                return Some(ModelCategory::Safety);
            }
            if v == "translation" {
                return Some(ModelCategory::Translation);
            }
            if v == "automatic-speech-recognition"
                || v == "text-to-speech"
                || v == "text-to-image"
                || v == "image-generation"
            {
                return Some(ModelCategory::Media);
            }
        }
    }

    None
}

/// True if `model_id` belongs to a known retired or non-tool legacy chat model.
fn is_known_unsupported_chat_model(model_id: &str) -> bool {
    let lower = model_id.trim().to_ascii_lowercase();
    let base = normalized_base_name(model_id);
    lower == "meta/muse-glimmer-30b"
        || base == "muse-glimmer-30b"
        || base.starts_with("gpt-3.5-turbo-instruct")
        || base.starts_with("o1-mini")
        || base.starts_with("o1-preview")
        || base.starts_with("babbage-")
        || base.starts_with("davinci-")
        || base.starts_with("claude-1")
        || base.starts_with("claude-2")
        || base.starts_with("claude-instant")
}

/// True if `model_id` belongs to a known tool-capable coding/chat family.
pub fn is_known_tool_capable_family(model_id: &str) -> bool {
    if is_known_unsupported_chat_model(model_id) {
        return false;
    }
    let base = normalized_base_name(model_id);
    if base.is_empty() {
        return false;
    }

    // Anthropic Claude 3+ / 4+ / 5+
    if base.starts_with("claude-3")
        || base.starts_with("claude-4")
        || base.starts_with("claude-5")
        || base.starts_with("claude-sonnet")
        || base.starts_with("claude-opus")
        || base.starts_with("claude-haiku")
    {
        return true;
    }

    // OpenAI GPT-4 / GPT-5 / o1 / o3 / o4 / gpt-oss
    if base.starts_with("gpt-4")
        || base.starts_with("gpt-5")
        || base.starts_with("chatgpt-4o")
        || base.starts_with("gpt-oss")
        || base == "o1"
        || base.starts_with("o1-")
        || base.starts_with("o3")
        || base.starts_with("o4")
    {
        return true;
    }

    // Google Gemini 2.0+ / 2.5+ / 3+ / 4+
    if base.starts_with("gemini-2.0")
        || base.starts_with("gemini-2.5")
        || base.starts_with("gemini-3")
        || base.starts_with("gemini-4")
    {
        return true;
    }

    // DeepSeek
    if base.starts_with("deepseek-") {
        return true;
    }

    // Qwen 2.5 / Qwen 3 / QwQ
    if base.starts_with("qwen2.5")
        || base.starts_with("qwen-2.5")
        || base.starts_with("qwen3")
        || base.starts_with("qwen-3")
        || base.starts_with("qwq")
    {
        return true;
    }

    // Zhipu GLM-4 / GLM-5
    if base.starts_with("glm-4")
        || base.starts_with("glm4")
        || base.starts_with("glm-5")
        || base.starts_with("glm5")
        || base.starts_with("glm-z1")
    {
        return true;
    }

    // NVIDIA Nemotron 3+ & Llama-Nemotron
    if base.starts_with("nemotron-3")
        || base.starts_with("nvidia-nemotron")
        || base.starts_with("llama-3.1-nemotron")
        || base.starts_with("llama-3.3-nemotron")
    {
        return true;
    }

    // Meta Llama 3.1 / 3.3 / 4
    if base.starts_with("llama-3.1")
        || base.starts_with("llama3.1")
        || base.starts_with("llama-3.3")
        || base.starts_with("llama3.3")
        || base.starts_with("llama-4")
        || base.starts_with("llama4")
    {
        return true;
    }

    // Mistral / Devstral / Codestral / Ministral / Magistral
    if base.starts_with("mistral")
        || base.starts_with("devstral")
        || base.starts_with("codestral")
        || base.starts_with("ministral")
        || base.starts_with("magistral")
    {
        return true;
    }

    // Moonshot Kimi / MiniMax / StepFun
    if base.starts_with("kimi-") || base.starts_with("minimax-") || base.starts_with("step-") {
        return true;
    }

    false
}

/// Conservative offline context-window defaults for well-known chat families when
/// a provider's `/v1/models` endpoint omits context length metadata.
pub fn known_context_window(model_id: &str) -> Option<u32> {
    let base = normalized_base_name(model_id);
    if base.starts_with("gemini-2.5")
        || base.starts_with("gemini-3")
        || base.starts_with("gemini-4")
    {
        Some(1_000_000)
    } else if base.starts_with("gpt-5") {
        Some(400_000)
    } else if base.starts_with("claude-")
        || base.starts_with("o3")
        || base.starts_with("o4")
        || base.starts_with("gpt-4.1")
    {
        Some(200_000)
    } else if base.starts_with("gpt-4")
        || base.starts_with("deepseek-")
        || base.starts_with("glm-4")
        || base.starts_with("glm-5")
        || base.starts_with("qwen2.5")
        || base.starts_with("qwen3")
        || base.starts_with("llama-3.1")
        || base.starts_with("llama-3.3")
        || base.starts_with("llama-4")
        || base.starts_with("mistral")
        || base.starts_with("devstral")
        || base.starts_with("codestral")
        || base.starts_with("nemotron-3")
        || base.starts_with("kimi-")
        || base.starts_with("minimax-")
        || base.starts_with("step-")
    {
        Some(128_000)
    } else {
        None
    }
}

/// 3-Tier model capability resolution:
/// 0. Non-chat filter (`model_category != Chat`) -> `ToolSupportStatus::Unsupported`.
/// 1. Tier 1: Explicit live metadata (`ToolCapability::Supported` / `Unsupported`).
/// 2. Tier 2: Bundled offline family catalog (`is_known_tool_capable_family`).
/// 3. Tier 3: Unlisted/custom chat models -> `ToolSupportStatus::Unverified`.
pub fn resolve_catalog_capability(
    _base_url: &str,
    model_id: &str,
    explicit_tool_cap: ToolCapability,
    raw_meta: Option<&Value>,
) -> CatalogResolution {
    let model_category = classify_model_category(model_id, raw_meta);
    if model_category != ModelCategory::Chat {
        return CatalogResolution {
            model_category,
            tool_support_status: ToolSupportStatus::Unsupported,
            known_context_window: None,
        };
    }

    let known_context_window = known_context_window(model_id);
    let tool_support_status = match explicit_tool_cap {
        ToolCapability::Supported => ToolSupportStatus::Verified,
        ToolCapability::Unsupported => ToolSupportStatus::Unsupported,
        ToolCapability::Unknown => {
            if is_known_unsupported_chat_model(model_id) {
                ToolSupportStatus::Unsupported
            } else if is_known_tool_capable_family(model_id) {
                ToolSupportStatus::Verified
            } else {
                ToolSupportStatus::Unverified
            }
        }
    };

    CatalogResolution {
        model_category,
        tool_support_status,
        known_context_window,
    }
}

/// Apply 3-tier catalog resolution to a [`Model`] in place.
pub fn apply_catalog_resolution(base_url: &str, model: &mut Model) {
    let lower = model.id.trim().to_ascii_lowercase();
    if lower == "meta/muse-glimmer-30b" {
        model.available = false;
    }

    let resolved = resolve_catalog_capability(base_url, &model.id, model.tool_capability, None);
    // Preserve non-chat categories discovered earlier from raw provider metadata.
    if model.model_category != ModelCategory::Chat {
        model.tool_support_status = ToolSupportStatus::Unsupported;
        model.tool_capability = ToolCapability::Unsupported;
        return;
    }
    model.model_category = resolved.model_category;
    model.tool_support_status = resolved.tool_support_status;
    model.tool_capability = match resolved.tool_support_status {
        ToolSupportStatus::Verified => ToolCapability::Supported,
        ToolSupportStatus::Unsupported => ToolCapability::Unsupported,
        ToolSupportStatus::Unverified => ToolCapability::Unknown,
    };
    if model.context_window.is_none() && model.model_category == ModelCategory::Chat {
        model.context_window = resolved.known_context_window;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_chat_models_are_classified_and_marked_unsupported() {
        let cases = [
            ("snowflake/arctic-embed-l", ModelCategory::Embedding),
            ("arctic-embed-l", ModelCategory::Embedding),
            ("nvidia/nv-embedqa-e5-v5", ModelCategory::Embedding),
            ("nvidia/nv-rerankqa-mistral-4b-v3", ModelCategory::Embedding),
            ("nvidia/nvclip", ModelCategory::Media),
            ("nvclip", ModelCategory::Media),
            ("openai/clip-vit-large-patch14", ModelCategory::Media),
            ("nvidia/nemoguard-content-safety", ModelCategory::Safety),
            ("nemoguard", ModelCategory::Safety),
            ("meta/llama-guard-3-8b", ModelCategory::Safety),
            ("omni-moderation-latest", ModelCategory::Safety),
            (
                "nvidia/riva-translate-4b-instruct",
                ModelCategory::Translation,
            ),
            ("riva-translate", ModelCategory::Translation),
            ("openai/whisper-large-v3", ModelCategory::Media),
            ("gpt-4o-mini-tts", ModelCategory::Media),
            ("nvidia/parakeet-ctc-1.1b-asr", ModelCategory::Media),
            (
                "stabilityai/stable-diffusion-xl-base-1.0",
                ModelCategory::Media,
            ),
            ("d-wave/ising-calibration", ModelCategory::Other),
            ("ising-calibration", ModelCategory::Other),
            ("nvidia/ai-synthetic-video-detector", ModelCategory::Media),
            ("acme/toxicity-classifier", ModelCategory::Other),
            ("acme/pii-detector", ModelCategory::Other),
            ("bigcode/starcoder2-15b", ModelCategory::Other),
            ("fastino/gliner2-pii", ModelCategory::Other),
            ("dslim/bert-base-ner", ModelCategory::Other),
            ("bigcode/santacoder", ModelCategory::Other),
            ("meta/codellama-7b-base", ModelCategory::Other),
        ];

        for (id, expected_category) in cases {
            let res = resolve_catalog_capability(
                "https://integrate.api.nvidia.com/v1",
                id,
                ToolCapability::Unknown,
                None,
            );
            assert_eq!(
                res.model_category, expected_category,
                "model `{id}` category mismatch"
            );
            assert_ne!(
                res.model_category,
                ModelCategory::Chat,
                "model `{id}` must be non-chat"
            );
            assert_eq!(
                res.tool_support_status,
                ToolSupportStatus::Unsupported,
                "non-chat model `{id}` must be Unsupported"
            );
        }
    }

    #[test]
    fn known_chat_and_coding_families_resolve_verified() {
        let cases = [
            "z-ai/glm-5.3-flash",
            "nvidia/nemotron-3.5-super",
            "nemotron-3.5-super",
            "claude-sonnet-4-5",
            "anthropic/claude-3-7-sonnet",
            "gpt-4o",
            "gpt-5.2",
            "o3-mini",
            "o4-mini",
            "gemini-2.5-pro",
            "gemini-3-flash",
            "gemini-4-hydrogen",
            "deepseek/deepseek-v3.2",
            "qwen/qwen3-coder-480b",
            "qwen2.5:7b",
            "meta/llama-3.3-70b-instruct",
            "meta/llama-4-maverick",
            "mistralai/mistral-large-4-1t-a52b",
            "devstral-small-2505",
            "codestral-2501",
            "moonshotai/kimi-k2.5",
            "minimaxai/minimax-m3.1-flash",
            "stepfun-ai/step-3.5-flash",
        ];

        for id in cases {
            let res = resolve_catalog_capability(
                "https://openrouter.ai/api/v1",
                id,
                ToolCapability::Unknown,
                None,
            );
            assert_eq!(
                res.model_category,
                ModelCategory::Chat,
                "model `{id}` should be Chat"
            );
            assert_eq!(
                res.tool_support_status,
                ToolSupportStatus::Verified,
                "model `{id}` should resolve Verified"
            );
        }
    }

    #[test]
    fn explicit_live_metadata_overrides_tier2_family_tables() {
        // Explicit Unsupported from OpenRouter supported_parameters overrides Tier 2 family match.
        let res_unsup = resolve_catalog_capability(
            "https://openrouter.ai/api/v1",
            "deepseek/deepseek-r1",
            ToolCapability::Unsupported,
            None,
        );
        assert_eq!(res_unsup.model_category, ModelCategory::Chat);
        assert_eq!(
            res_unsup.tool_support_status,
            ToolSupportStatus::Unsupported
        );

        // Explicit Supported from Ollama /api/show verifies an otherwise unlisted custom model.
        let res_sup = resolve_catalog_capability(
            "http://localhost:11434/v1",
            "acme/custom-local-model:latest",
            ToolCapability::Supported,
            None,
        );
        assert_eq!(res_sup.model_category, ModelCategory::Chat);
        assert_eq!(res_sup.tool_support_status, ToolSupportStatus::Verified);

        // Unlisted custom chat model with no live metadata stays Unverified.
        let res_unverified = resolve_catalog_capability(
            "https://custom.example.com/v1",
            "acme/custom-unlisted-model",
            ToolCapability::Unknown,
            None,
        );
        assert_eq!(res_unverified.model_category, ModelCategory::Chat);
        assert_eq!(
            res_unverified.tool_support_status,
            ToolSupportStatus::Unverified
        );
    }

    #[test]
    fn raw_metadata_modality_classifies_non_chat_models() {
        let openrouter_embed = serde_json::json!({
            "id": "custom/obscure-name",
            "architecture": { "output_modalities": ["embeddings"] }
        });
        assert_eq!(
            classify_model_category("custom/obscure-name", Some(&openrouter_embed)),
            ModelCategory::Embedding
        );

        let openrouter_multimodal_chat = serde_json::json!({
            "id": "custom/vision-chat",
            "architecture": { "input_modalities": ["text", "image"], "output_modalities": ["text"] }
        });
        assert_eq!(
            classify_model_category("custom/vision-chat", Some(&openrouter_multimodal_chat)),
            ModelCategory::Chat
        );

        let ollama_embed = serde_json::json!({
            "capabilities": ["embedding"]
        });
        assert_eq!(
            classify_model_category("custom-vec:latest", Some(&ollama_embed)),
            ModelCategory::Embedding
        );
    }

    #[test]
    fn apply_catalog_resolution_preserves_non_chat_category_from_metadata() {
        let mut model: Model = serde_json::from_value(serde_json::json!({
            "id": "custom/obscure-vec",
            "architecture": { "output_modalities": ["embeddings"] }
        }))
        .expect("deserialize model");
        assert_eq!(model.model_category, ModelCategory::Embedding);
        apply_catalog_resolution("https://openrouter.ai/api/v1", &mut model);
        assert_eq!(model.model_category, ModelCategory::Embedding);
        assert_eq!(model.tool_support_status, ToolSupportStatus::Unsupported);
        assert_eq!(model.tool_capability, ToolCapability::Unsupported);
    }
}
