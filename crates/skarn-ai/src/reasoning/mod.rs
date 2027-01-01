//! Per-model reasoning capability discovery, family tables, and native wire passthrough.

mod capability;
mod discovery;
mod ollama;

#[cfg(test)]
mod tests;

pub(crate) use capability::model_leaf;
pub use capability::{
    infer_reasoning_capability, infer_vision_support, is_valid_openai_reasoning_effort,
    normalize_reasoning_effort, resolve_effort_for_capability, ProviderKind, ReasoningCapability,
    ReasoningKind,
};
pub use discovery::{
    apply_provider_reasoning_policy, extract_explicit_reasoning_capability,
    extract_explicit_vision_support,
};
pub use ollama::{
    anthropic_thinking_budget, gemini_thinking_budget, get_cached_ollama_show, ollama_root_url,
    parse_ollama_show_response, put_cached_ollama_show, CachedOllamaShow,
};
