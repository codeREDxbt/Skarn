#[cfg(test)]
mod cases {
    use super::super::*;
    use crate::chat_types::{ToolCall, ToolSpec};
    use crate::reasoning::{normalize_reasoning_effort, ReasoningCapability};

    #[test]
    fn chat_request_serializes_stream_flag_and_omits_max_tokens() {
        let req = ChatRequest::new("m", vec![ChatMessage::user("hi")]).with_stream(true);
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["model"], "m");
        assert_eq!(json["stream"], true);
        assert_eq!(json["messages"][0]["role"], "user");
        assert!(json.get("max_tokens").is_none());

        let req = req.with_stream(false);
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["stream"], false);
    }

    #[test]
    fn agent_fields_round_trip_and_stay_absent_on_plain_messages() {
        // A plain pre-agent request carries no tool fields on the wire.
        let plain = ChatRequest::new("m", vec![ChatMessage::user("hi")]);
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("tools").is_none());
        let first_message = &json["messages"][0];
        assert!(first_message.get("tool_calls").is_none());
        assert!(first_message.get("tool_call_id").is_none());
        // And deserializes back (old transcripts keep working).
        let back: ChatRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back, plain);

        // An agent request: manifest armed, an assistant tool_call
        // message, and a tool-result message.
        let manifest = vec![ToolSpec::new(
            "read_file",
            "Read a workspace file",
            serde_json::json!({"type": "object"}),
        )];
        let call = ToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"src/main.rs"}"#.into(),
        };
        let mut message = ChatMessage::assistant("I'll read it.");
        message.tool_calls = Some(vec![call]);
        let request = ChatRequest::new(
            "m",
            vec![message, ChatMessage::tool_result("call_1", "fn main() {}")],
        )
        .with_tools(manifest);
        let json = serde_json::to_value(&request).unwrap();
        assert!(json["tools"].is_array());
        assert!(json["messages"][0]["tool_calls"].is_array());
        assert_eq!(json["messages"][1]["role"], "tool");
        assert_eq!(json["messages"][1]["tool_call_id"], "call_1");

        let back: ChatRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back, request);
    }

    #[test]
    fn model_deserializes_minimal_and_aliased_fields() {
        let json = serde_json::json!({ "id": "glm-5.3" });
        let model: Model = serde_json::from_value(json).unwrap();
        assert_eq!(model.id, "glm-5.3");
        assert!(model.supports_streaming, "streaming defaults to true");
        assert_eq!(model.tool_capability, ToolCapability::Unknown);
        assert!(model.available);
        assert_eq!(model.price_per_1k_input, 0.0);

        let json = serde_json::json!({
            "id": "m2", "name": "Model Two", "context_length": 128000
        });
        let model: Model = serde_json::from_value(json).unwrap();
        assert_eq!(model.display_name, "Model Two");
        assert_eq!(model.context_window, Some(128000));
        assert_eq!(model.tool_capability, ToolCapability::Unknown);
    }

    #[test]
    fn model_honors_explicit_tool_capability_and_keeps_missing_unknown() {
        let supported: Model =
            serde_json::from_value(serde_json::json!({ "id": "m1", "supports_tools": true }))
                .unwrap();
        assert_eq!(supported.tool_capability, ToolCapability::Supported);
        assert!(supported.supports_tools());

        let unsupported: Model =
            serde_json::from_value(serde_json::json!({ "id": "m2", "supports_tools": false }))
                .unwrap();
        assert_eq!(unsupported.tool_capability, ToolCapability::Unsupported);
        assert!(!unsupported.supports_tools());

        let tri_state: Model = serde_json::from_value(
            serde_json::json!({ "id": "m3", "tool_capability": "unsupported" }),
        )
        .unwrap();
        assert_eq!(tri_state.tool_capability, ToolCapability::Unsupported);

        let missing: Model = serde_json::from_value(
            serde_json::json!({ "id": "m4", "object": "model", "owned_by": "nvidia" }),
        )
        .unwrap();
        assert_eq!(missing.tool_capability, ToolCapability::Unknown);
        assert!(!missing.supports_tools());

        let openrouter_thinking: Model = serde_json::from_value(serde_json::json!({
            "id": "openrouter/custom-reasoner",
            "supported_parameters": ["tools", "reasoning", "include_reasoning"],
            "supported_efforts": ["low", "medium", "high", "xhigh"],
            "default_effort": "medium",
            "mandatory": false,
            "architecture": { "input_modalities": ["text", "image"] }
        }))
        .unwrap();
        assert_eq!(
            openrouter_thinking.reasoning_capability.kind,
            crate::reasoning::ReasoningKind::Levels
        );
        assert_eq!(
            openrouter_thinking.reasoning_capability.supported_levels,
            vec!["low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            openrouter_thinking
                .reasoning_capability
                .default_level
                .as_deref(),
            Some("medium")
        );
        assert!(!openrouter_thinking.reasoning_capability.mandatory);
        assert!(openrouter_thinking.supports_vision);

        let openrouter_plain: Model = serde_json::from_value(serde_json::json!({
            "id": "openrouter/plain-chat",
            "supported_parameters": ["tools", "temperature"]
        }))
        .unwrap();
        assert_eq!(
            openrouter_plain.reasoning_capability.kind,
            crate::reasoning::ReasoningKind::None
        );
        assert!(openrouter_plain
            .reasoning_capability
            .supported_levels
            .is_empty());
        assert!(!openrouter_plain.supports_vision);

        let deepseek_r1: Model = serde_json::from_value(serde_json::json!({
            "id": "deepseek-reasoner"
        }))
        .unwrap();
        assert_eq!(
            deepseek_r1.reasoning_capability.kind,
            crate::reasoning::ReasoningKind::Toggle
        );
        assert!(deepseek_r1.reasoning_capability.mandatory);
    }

    #[test]
    fn compute_cost_usd_uses_per_1k_prices() {
        let model = Model {
            id: "m".into(),
            display_name: "m".into(),
            context_window: None,
            price_per_1k_input: 0.5,
            price_per_1k_output: 1.5,
            supports_streaming: true,
            tool_capability: ToolCapability::Unsupported,
            tool_support_status: ToolSupportStatus::Unsupported,
            model_category: ModelCategory::Chat,
            reasoning_capability: ReasoningCapability::none(),
            supports_vision: false,
            available: true,
            family: String::new(),
        };
        assert!((compute_cost_usd(&model, 1000, 1000) - 2.0).abs() < 1e-12);
        assert!((compute_cost_usd(&model, 250, 0) - 0.125).abs() < 1e-12);
    }

    #[test]
    fn normalize_reasoning_effort_preserves_native_levels_and_maps_legacy() {
        assert_eq!(normalize_reasoning_effort("quick").as_deref(), Some("low"));
        assert_eq!(
            normalize_reasoning_effort("standard").as_deref(),
            Some("medium")
        );
        assert_eq!(normalize_reasoning_effort("max").as_deref(), Some("max"));
        assert_eq!(normalize_reasoning_effort("none").as_deref(), Some("none"));
        assert_eq!(
            normalize_reasoning_effort("xhigh").as_deref(),
            Some("xhigh")
        );
        assert_eq!(normalize_reasoning_effort("default").as_deref(), None);
        assert_eq!(normalize_reasoning_effort("  ").as_deref(), None);

        let req = ChatRequest::new("m", vec![]).with_reasoning_effort(Some("standard".into()));
        assert_eq!(req.reasoning_effort.as_deref(), Some("medium"));
    }

    #[test]
    fn image_validation_bounds_and_debug_redaction() {
        let valid_b64 = "iVBORw0KGgo="; // 8 decoded bytes
        let img = validate_image_attachment(
            "image/png",
            valid_b64,
            Some("clip.png".into()),
            Some(10),
            Some(10),
        )
        .expect("valid png");
        assert_eq!(img.decoded_bytes, 8);
        let debug = format!("{:?}", ChatMessage::user_with_images("look", vec![img]));
        assert!(!debug.contains(valid_b64));
        assert!(debug.contains("[image: image/png, 8B]"));

        assert!(validate_image_attachment("image/svg+xml", valid_b64, None, None, None).is_err());
        let oversized = "A".repeat(7_000_000); // > 5 MB decoded
        assert!(validate_image_attachment("image/png", &oversized, None, None, None).is_err());
    }

    #[test]
    fn image_scrub_handles_mixed_case_and_line_wraps_and_strict_base64_header() {
        let raw = "DATA:IMAGE/PNG;BASE64,iVBOR\nw0KGgo= trailing";
        let scrubbed = scrub_image_data_urls(raw);
        assert!(!scrubbed.contains("iVBOR"));
        assert!(!scrubbed.contains("w0KGgo="));
        assert!(scrubbed.ends_with(" trailing"));

        assert!(validate_image_attachment(
            "image/png",
            "data:image/png;base64evil,iVBORw0KGgo=",
            None,
            None,
            None,
        )
        .is_err());
    }

    #[test]
    fn model_deserialize_rejects_non_finite_prices_and_defaults_display_name() {
        let m: Model = serde_json::from_value(serde_json::json!({
            "id": "glm-5.3",
            "price_per_1k_input": "NaN",
            "price_per_1k_output": "inf"
        }))
        .expect("deserialize model");
        assert_eq!(m.price_per_1k_input, 0.0);
        assert_eq!(m.price_per_1k_output, 0.0);
        assert_eq!(m.display_name, "glm-5.3");
    }
}
