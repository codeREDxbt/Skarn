//! Model catalog DTO conversion, active-model reconciliation, tool capability probing, and discovery errors.

use super::*;

pub(crate) fn bare_model_with_policy(
    id: String,
    base_url: &str,
    cache: &ToolCapabilityCache,
) -> Model {
    let mut bare = Model {
        display_name: id.clone(),
        id,
        context_window: None,
        price_per_1k_input: 0.0,
        price_per_1k_output: 0.0,
        supports_streaming: true,
        tool_capability: ToolCapability::Unknown,
        tool_support_status: ToolSupportStatus::Unverified,
        model_category: ModelCategory::Chat,
        reasoning_capability: skarn_ai::ReasoningCapability::default(),
        supports_vision: false,
        available: true,
        family: String::new(),
    };
    skarn_ai::apply_model_policy(base_url, &mut bare);
    let provider_id = skarn_ai::infer_provider_id(base_url);
    cache.apply_to_model(provider_id, base_url, &mut bare);
    bare
}

pub(crate) fn model_dto(model: &Model) -> ModelDto {
    ModelDto {
        id: model.id.clone(),
        display_name: if model.display_name.is_empty() {
            model.id.clone()
        } else {
            model.display_name.clone()
        },
        available: model.is_available(),
        tool_capability: match model.tool_capability {
            ToolCapability::Supported => ToolCapabilityDto::Supported,
            ToolCapability::Unsupported => ToolCapabilityDto::Unsupported,
            ToolCapability::Unknown => ToolCapabilityDto::Unknown,
        },
        tool_support_status: match model.tool_support_status {
            ToolSupportStatus::Verified => ToolSupportStatusDto::Verified,
            ToolSupportStatus::Unsupported => ToolSupportStatusDto::Unsupported,
            ToolSupportStatus::Unverified => ToolSupportStatusDto::Unverified,
        },
        model_category: match model.model_category {
            ModelCategory::Chat => ModelCategoryDto::Chat,
            ModelCategory::Embedding => ModelCategoryDto::Embedding,
            ModelCategory::Safety => ModelCategoryDto::Safety,
            ModelCategory::Translation => ModelCategoryDto::Translation,
            ModelCategory::Media => ModelCategoryDto::Media,
            ModelCategory::Other => ModelCategoryDto::Other,
        },
        context_window: model.context_window,
        reasoning_capability: ReasoningCapabilityDto {
            kind: match model.reasoning_capability.kind {
                skarn_ai::ReasoningKind::None => ReasoningKindDto::None,
                skarn_ai::ReasoningKind::Toggle => ReasoningKindDto::Toggle,
                skarn_ai::ReasoningKind::Levels => ReasoningKindDto::Levels,
                skarn_ai::ReasoningKind::Budget => ReasoningKindDto::Budget,
            },
            supported_levels: model.reasoning_capability.supported_levels.clone(),
            default_level: model.reasoning_capability.default_level.clone(),
            mandatory: model.reasoning_capability.mandatory,
            supports_custom_passthrough: model.reasoning_capability.supports_custom_passthrough,
        },
        supports_vision: model.supports_vision,
    }
}

/// Preserve an existing explicit model selection across catalog refreshes and
/// reconnects (canonicalizing casing if matched). Only pick an initial default
/// when there is genuinely no prior selection, preferring chat-capable,
/// tool-verified, available models.
pub fn reconcile_catalog_active_model(current: Option<String>, models: &[Model]) -> Option<String> {
    if let Some(existing) = current
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        if let Some(matched) = models
            .iter()
            .find(|model| model.id == existing || model.id.eq_ignore_ascii_case(existing))
        {
            return Some(matched.id.clone());
        }
        return Some(existing.to_owned());
    }
    models
        .iter()
        .find(|model| {
            model.model_category == ModelCategory::Chat
                && model.is_available()
                && model.tool_capability == ToolCapability::Supported
        })
        .or_else(|| {
            models.iter().find(|model| {
                model.model_category == ModelCategory::Chat
                    && model.is_available()
                    && model.tool_capability != ToolCapability::Unsupported
            })
        })
        .or_else(|| {
            models
                .iter()
                .find(|model| model.model_category == ModelCategory::Chat && model.is_available())
        })
        .or_else(|| models.iter().find(|model| model.is_available()))
        .map(|model| model.id.clone())
}

fn compatible_model_hint(models: &[Model]) -> String {
    let mut suggested: Vec<&str> = models
        .iter()
        .filter(|model| model.is_available() && model.tool_capability == ToolCapability::Supported)
        .map(|model| model.id.as_str())
        .take(3)
        .collect();
    if suggested.is_empty() {
        "Refresh the model catalog and select a verified tool-capable model.".to_owned()
    } else {
        suggested.dedup();
        format!("Try a tool-capable model such as {}.", suggested.join(", "))
    }
}

pub(super) fn model_unavailable_error(
    model_id: &str,
    catalog: &[Model],
    retired: bool,
) -> ProtocolErrorDto {
    let available_hint: Vec<&str> = catalog
        .iter()
        .filter(|model| model.is_available())
        .map(|model| model.id.as_str())
        .take(3)
        .collect();
    let suggestion = if available_hint.is_empty() {
        "Refresh the model catalog or choose an active model.".to_owned()
    } else {
        format!(
            "Refresh the model catalog or select an available model such as {}.",
            available_hint.join(", ")
        )
    };
    let detail = if retired {
        format!(
            "Model '{model_id}' is retired/end-of-life or unavailable and cannot be used. {suggestion}"
        )
    } else {
        format!(
            "Selected model '{model_id}' is no longer present in the provider's model catalog. {suggestion}"
        )
    };
    ProtocolErrorDto {
        code: "model_unavailable".into(),
        message: detail,
        retryable: false,
        ..Default::default()
    }
}

fn run_blocking_probe<F, T>(future: F) -> Result<T, String>
where
    F: std::future::Future<Output = T> + Send,
    T: Send,
{
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("skarn-capability-probe".into())
            .spawn_scoped(scope, || crate::async_rt::block_on(future))
            .map_err(|err| format!("Could not start capability validation worker: {err}"))?
            .join()
            .map_err(|_| "Capability validation worker panicked".to_owned())
    })
}

/// Gate an agent turn or workflow ask before sending a tool manifest:
/// - `Supported`: allowed.
/// - `Unsupported`: rejected locally (`model_capability_unsupported`) with no manifest sent.
/// - `Unknown`: runs a cached non-streaming `complete_chat` probe; fails closed
///   with `model_capability_unknown` / `model_capability_unsupported` if validation fails.
pub(crate) fn ensure_tool_capability_ready(
    cache: &ToolCapabilityCache,
    catalog_models: &[Model],
    base_url: &str,
    api_key: &str,
    model: &mut Model,
) -> Result<(), ProtocolErrorDto> {
    if !model.is_available() {
        return Err(model_unavailable_error(&model.id, catalog_models, true));
    }
    match model.tool_capability {
        ToolCapability::Supported => Ok(()),
        ToolCapability::Unsupported => {
            let hint = compatible_model_hint(catalog_models);
            Err(ProtocolErrorDto {
                code: "model_capability_unsupported".into(),
                message: format!(
                    "Model '{}' does not support tool calling and cannot run agent turns. {hint}",
                    model.id
                ),
                retryable: false,
                ..Default::default()
            })
        }
        ToolCapability::Unknown => {
            let provider_id = skarn_ai::infer_provider_id(base_url);
            if let Some(cached) = cache.get_any(provider_id, base_url, &model.id) {
                match cached {
                    CachedCapabilityEntry::Supported => {
                        model.tool_capability = ToolCapability::Supported;
                        model.tool_support_status = ToolSupportStatus::Verified;
                        return Ok(());
                    }
                    CachedCapabilityEntry::Unsupported(reason) => {
                        model.tool_capability = ToolCapability::Unsupported;
                        model.tool_support_status = ToolSupportStatus::Unsupported;
                        return Err(ProtocolErrorDto {
                            code: "model_capability_unsupported".into(),
                            message: reason,
                            retryable: false,
                            ..Default::default()
                        });
                    }
                }
            }

            let client = skarn_ai::SkarnClient::new(base_url, api_key);
            let probe =
                run_blocking_probe(client.probe_tool_capability(&model.id)).map_err(|err| {
                    ProtocolErrorDto {
                        code: "model_capability_unknown".into(),
                        message: format!(
                            "Could not verify tool-calling capability for model '{}': {err}",
                            model.id
                        ),
                        retryable: true,
                        ..Default::default()
                    }
                })?;

            match probe {
                Ok(ToolProbeOutcome::Supported) => {
                    cache.record_provider_probe(
                        provider_id,
                        base_url,
                        &model.id,
                        CachedCapabilityEntry::Supported,
                    );
                    model.tool_capability = ToolCapability::Supported;
                    model.tool_support_status = ToolSupportStatus::Verified;
                    Ok(())
                }
                Ok(ToolProbeOutcome::Unsupported(reason)) => {
                    let message = format!(
                        "Model '{}' does not support tool calling: {reason} {}",
                        model.id,
                        compatible_model_hint(catalog_models)
                    );
                    cache.record_provider_probe(
                        provider_id,
                        base_url,
                        &model.id,
                        CachedCapabilityEntry::Unsupported(message.clone()),
                    );
                    model.tool_capability = ToolCapability::Unsupported;
                    model.tool_support_status = ToolSupportStatus::Unsupported;
                    Err(ProtocolErrorDto {
                        code: "model_capability_unsupported".into(),
                        message,
                        retryable: false,
                        ..Default::default()
                    })
                }
                Ok(ToolProbeOutcome::Inconclusive(reason)) => {
                    if reason.contains("HTTP 404") {
                        let message = format!(
                            "Model '{}' does not support chat/tool completions at this endpoint (HTTP 404). {}",
                            model.id,
                            compatible_model_hint(catalog_models)
                        );
                        cache.record_provider_probe(
                            provider_id,
                            base_url,
                            &model.id,
                            CachedCapabilityEntry::Unsupported(message.clone()),
                        );
                        model.tool_capability = ToolCapability::Unsupported;
                        model.tool_support_status = ToolSupportStatus::Unsupported;
                        return Err(ProtocolErrorDto {
                            code: "model_capability_unsupported".into(),
                            message,
                            retryable: false,
                            ..Default::default()
                        });
                    }
                    let message = format!(
                        "Tool-calling capability for model '{}' could not be confirmed: {reason} {}",
                        model.id,
                        compatible_model_hint(catalog_models)
                    );
                    Err(ProtocolErrorDto {
                        code: "model_capability_unknown".into(),
                        message,
                        retryable: true,
                        ..Default::default()
                    })
                }
                Err(err) => {
                    if skarn_ai::classify_failure(&err) == skarn_ai::GatewayFailure::Auth {
                        return Err(to_protocol_error(&err, api_key));
                    }
                    let retryable = matches!(
                        skarn_ai::classify_failure(&err),
                        skarn_ai::GatewayFailure::Timeout
                            | skarn_ai::GatewayFailure::Network
                            | skarn_ai::GatewayFailure::Unavailable
                    );
                    Err(ProtocolErrorDto {
                        code: "model_capability_unknown".into(),
                        message: redact(
                            &format!(
                                "Could not verify tool-calling capability for model '{}': {}. {}",
                                model.id,
                                skarn_ai::user_message(&err),
                                compatible_model_hint(catalog_models)
                            ),
                            api_key,
                        ),
                        retryable,
                        ..Default::default()
                    })
                }
            }
        }
    }
}

pub(crate) fn discovery_error_message(base_url: &str, api_key: &str, error: &SkarnError) -> String {
    let provider = skarn_ai::safe_provider_label(base_url);
    let safe_err = redact(&skarn_ai::user_message(error), api_key);
    let detail = match skarn_ai::classify_failure(error) {
        skarn_ai::GatewayFailure::Auth => {
            let raw = redact(&error.to_string(), api_key);
            format!(
                "Model discovery failed at {provider}: credentials were rejected ({raw}). Check your API key and account access."
            )
        }
        skarn_ai::GatewayFailure::Timeout => format!(
            "Model discovery failed at {provider}: request timed out ({safe_err}). Credentials could not be verified."
        ),
        skarn_ai::GatewayFailure::Network => format!(
            "Model discovery failed at {provider}: could not reach the provider ({safe_err}). Credentials could not be verified."
        ),
        skarn_ai::GatewayFailure::Unavailable => format!(
            "Model discovery failed at {provider}: provider unavailable ({safe_err}). Credentials could not be verified."
        ),
        skarn_ai::GatewayFailure::ModelUnavailable
        | skarn_ai::GatewayFailure::ToolUnsupported
        | skarn_ai::GatewayFailure::Rejected
        | skarn_ai::GatewayFailure::InvalidResponse => format!(
            "Model discovery failed at {provider}: {safe_err}. Credentials could not be verified against the model catalog."
        ),
    };
    redact(&detail, api_key)
}

pub fn discovery_protocol_error(
    base_url: &str,
    api_key: &str,
    error: &SkarnError,
) -> ProtocolErrorDto {
    let retryable = matches!(
        skarn_ai::classify_failure(error),
        skarn_ai::GatewayFailure::Timeout
            | skarn_ai::GatewayFailure::Network
            | skarn_ai::GatewayFailure::Unavailable
    );
    ProtocolErrorDto {
        code: "model_discovery_failed".into(),
        message: discovery_error_message(base_url, api_key, error),
        retryable,
        ..Default::default()
    }
}

pub fn empty_catalog_protocol_error(base_url: &str) -> ProtocolErrorDto {
    let provider = skarn_ai::safe_provider_label(base_url);
    ProtocolErrorDto {
        code: "model_discovery_failed".into(),
        message: format!(
            "Model discovery failed at {provider}: the provider returned an empty model catalog."
        ),
        retryable: false,
        ..Default::default()
    }
}
