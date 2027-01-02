#[cfg(test)]
mod cases {
    use super::super::*;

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

    #[test]
    fn provider_detect_uses_host_matching_not_substrings() {
        assert_eq!(
            ProviderKind::detect("https://baz.ai/v1", "custom-model"),
            ProviderKind::Custom
        );
        assert_eq!(
            ProviderKind::detect(
                "https://evil.example/?ref=api.anthropic.com",
                "custom-model"
            ),
            ProviderKind::Custom
        );
        assert_eq!(
            ProviderKind::detect("http://localhost:11434/api/chat", "llama3"),
            ProviderKind::Ollama
        );
        assert_eq!(
            ollama_root_url("http://localhost:11434/api/chat"),
            "http://localhost:11434"
        );
        assert_eq!(
            ollama_root_url("http://localhost:11434/v1/chat/completions"),
            "http://localhost:11434"
        );
    }
}
