//! `SessionEngine` model, provider catalog, connection, and context-window accessors.

use super::*;

impl SessionEngine {
    pub(crate) fn base_url(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .base_url
            .clone()
    }

    /// The live agent request/turn for a session, when one is running. Child
    /// cards group under it; a background child may outlive the turn, in
    /// which case the relay mints its own ids.
    pub(super) fn active_request_for_session(
        &self,
        session_id: &SessionId,
    ) -> Option<(RequestId, TurnId)> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .active
            .iter()
            .find_map(|(request_id, active)| match active {
                ActiveRequest::Agent {
                    session_id: owner,
                    turn_id,
                    ..
                } if owner == session_id => Some((request_id.clone(), turn_id.clone())),
                _ => None,
            })
    }

    pub(crate) fn set_base_url(&self, base_url: String) {
        self.tool_capability_cache.clear_base_url(&base_url);
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.tool_capability_cache.clear_base_url(&inner.base_url);
        inner.connection_generation = inner.connection_generation.wrapping_add(1);
        inner.base_url = base_url;
    }

    pub(crate) fn key_source(&self) -> &ApiKeySource {
        &self.config.key_source
    }

    pub(crate) fn tool_capability_cache(&self) -> Arc<ToolCapabilityCache> {
        Arc::clone(&self.tool_capability_cache)
    }

    pub fn catalog_models(&self) -> Vec<Model> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .models
            .clone()
    }

    pub(crate) fn last_connection_error(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_connection_error
            .clone()
    }

    pub(crate) fn set_last_connection_error(&self, error: Option<String>) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_connection_error = error;
    }

    pub(crate) fn clear_capability_cache_for(&self, base_url: &str) {
        self.tool_capability_cache.clear_base_url(base_url);
    }

    pub(crate) fn set_provider_models(
        &self,
        provider_models: BTreeMap<String, skarn_settings::ProviderHarnessConfig>,
    ) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .provider_models = provider_models;
    }

    pub(crate) fn active_provider_id(&self) -> String {
        let base_url = self.base_url();
        skarn_ai::infer_provider_id(&base_url).to_owned()
    }

    pub(super) fn build_discovered_catalog(&self, inner: &EngineInner) -> Vec<Model> {
        let provider_id = skarn_ai::infer_provider_id(&inner.base_url);
        let mut catalog: Vec<Model> = inner.models.clone();
        for model in &mut catalog {
            self.tool_capability_cache
                .apply_to_model(provider_id, &inner.base_url, model);
        }
        if let Some(harness) = inner.provider_models.get(provider_id) {
            for custom_id in &harness.custom_models {
                let trimmed = custom_id.trim();
                if trimmed.is_empty() || catalog.iter().any(|m| m.id.eq_ignore_ascii_case(trimmed))
                {
                    continue;
                }
                let mut custom = bare_model_with_policy(
                    trimmed.to_owned(),
                    &inner.base_url,
                    &self.tool_capability_cache,
                );
                custom.display_name = trimmed.to_owned();
                catalog.push(custom);
            }
        }
        catalog
    }

    pub(crate) fn apply_cached_capabilities_to_models(&self, models: &mut [Model]) {
        let base_url = self.base_url();
        let provider_id = skarn_ai::infer_provider_id(&base_url);
        for model in models {
            self.tool_capability_cache
                .apply_to_model(provider_id, &base_url, model);
        }
    }

    pub(crate) fn update_catalog_tool_capability(
        &self,
        model_id: &str,
        capability: ToolCapability,
    ) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for model in &mut inner.models {
            if model.id == model_id || model.id.eq_ignore_ascii_case(model_id) {
                model.tool_capability = capability;
                model.tool_support_status = ToolSupportStatus::from_tool_capability(capability);
            }
        }
    }

    pub(crate) fn set_models_and_connection(
        &self,
        mut models: Vec<Model>,
        connection: ConnectionStatus,
        active_model: Option<String>,
    ) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let provider_id = skarn_ai::infer_provider_id(&inner.base_url);
        for model in &mut models {
            self.tool_capability_cache
                .apply_to_model(provider_id, &inner.base_url, model);
        }
        inner.models = models;
        inner.connection_generation = inner.connection_generation.wrapping_add(1);
        inner.connection = connection;
        if connection == ConnectionStatus::Connected {
            inner.last_connection_error = None;
        }
        inner.active_model = active_model;
    }

    // -----------------------------------------------------------------
    // Snapshot accessors (the bootstrap)
    // -----------------------------------------------------------------

    pub(crate) fn connection(&self) -> ConnectionStatus {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .connection
    }

    pub(crate) fn discovered_models_dto(&self) -> Vec<ModelDto> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.build_discovered_catalog(&inner)
            .iter()
            .map(model_dto)
            .collect()
    }

    pub(crate) fn models_dto(&self) -> Vec<ModelDto> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let provider_id = skarn_ai::infer_provider_id(&inner.base_url);
        let catalog = self.build_discovered_catalog(&inner);
        let harness = inner.provider_models.get(provider_id);
        let enabled_list = harness.map(|h| h.enabled_models.as_slice()).unwrap_or(&[]);
        let custom_list = harness.map(|h| h.custom_models.as_slice()).unwrap_or(&[]);

        catalog
            .iter()
            .filter(|model| {
                if !enabled_list.is_empty() {
                    enabled_list
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(&model.id))
                } else {
                    model.model_category == ModelCategory::Chat
                        || custom_list
                            .iter()
                            .any(|id| id.eq_ignore_ascii_case(&model.id))
                }
            })
            .map(model_dto)
            .collect()
    }

    pub fn active_model_id(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_model
            .clone()
    }

    fn resolve_context_window_locked(&self, inner: &EngineInner, model_id: Option<&str>) -> u64 {
        let candidate = model_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                inner
                    .active_model
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            });
        let Some(id) = candidate else {
            return 0;
        };
        let catalog = self.build_discovered_catalog(inner);
        if let Some(found) = catalog.iter().find(|model| {
            model.id == id
                || model.id.eq_ignore_ascii_case(id)
                || model.display_name.eq_ignore_ascii_case(id)
        }) {
            if let Some(cw) = found.context_window {
                return u64::from(cw);
            }
        }
        u64::from(skarn_ai::known_context_window(id).unwrap_or(0))
    }

    pub(super) fn project_session_context_usage_locked(
        &self,
        inner: &EngineInner,
        session: &ChatSession,
        rules_chars: usize,
    ) -> ContextWindowUsageDto {
        let context_window = self.resolve_context_window_locked(inner, session.model.as_deref());
        let start = if session.handoff_bridge_summary.is_some()
            && session.handoff_bridge_after_len <= session.messages.len()
        {
            session.handoff_bridge_after_len
        } else if session.compaction.is_compacted() {
            session
                .messages
                .len()
                .saturating_sub(session.compaction.keep_last.max(1))
        } else {
            0
        };
        let active_slice = &session.messages[start..];
        let chat_messages: Vec<ChatMessage> =
            active_slice.iter().map(stored_message_to_chat).collect();
        let compacted_summary_tokens = if let Some(ref bridge) = session.handoff_bridge_summary {
            if start == session.handoff_bridge_after_len && !bridge.trim().is_empty() {
                (bridge.chars().count() / 4) as u64
            } else {
                0
            }
        } else if session.compaction.is_compacted() {
            (session.compaction.summary_chars / 4) as u64
        } else {
            0
        };
        let attachments_tokens: u64 = active_slice
            .iter()
            .map(|msg| {
                let img_tokens = (msg.images.len() as u64) * 256;
                let mention_chars: usize = msg
                    .context_mentions
                    .iter()
                    .map(|m| {
                        m.label.chars().count()
                            + m.path.as_deref().unwrap_or("").chars().count()
                            + m.metadata.as_deref().unwrap_or("").chars().count()
                            + m.content.as_deref().unwrap_or("").chars().count()
                            + 16
                    })
                    .sum();
                img_tokens + (mention_chars / 4) as u64
            })
            .sum();
        let (system_and_rules_tokens, tools_tokens) =
            estimate_system_and_tools_breakdown(session.mode, rules_chars);
        let system_and_tools_tokens = system_and_rules_tokens.saturating_add(tools_tokens);
        let projected =
            skarn_ai::project_context_window_usage(skarn_ai::ContextWindowProjectionInput {
                context_window,
                compaction_threshold_ratio: skarn_ai::CONTEXT_COMPACTION_THRESHOLD_RATIO,
                system_and_tools_tokens,
                messages: &chat_messages,
                attachments_tokens,
                compacted_summary_tokens,
                latest_usage: session.latest_usage,
            });
        let (proj_sys_rules, proj_tools) =
            if projected.system_and_tools_tokens >= system_and_tools_tokens {
                (system_and_rules_tokens, tools_tokens)
            } else {
                let sys_r = system_and_rules_tokens.min(projected.system_and_tools_tokens);
                (
                    sys_r,
                    projected.system_and_tools_tokens.saturating_sub(sys_r),
                )
            };
        ContextWindowUsageDto {
            used_tokens: projected.used_tokens,
            context_window: projected.context_window,
            compaction_threshold_ratio: projected.compaction_threshold_ratio,
            system_and_tools_tokens: projected.system_and_tools_tokens,
            system_and_rules_tokens: proj_sys_rules,
            tools_tokens: proj_tools,
            messages_tokens: projected.messages_tokens,
            attachments_tokens: projected.attachments_tokens,
            is_estimated: projected.is_estimated,
        }
    }

    pub(crate) fn session_context_usage(
        &self,
        session_id: &SessionId,
    ) -> Option<ContextWindowUsageDto> {
        let rules_chars = self
            .rules_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .1
            .chars()
            .count();
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .sessions
            .get(session_id)
            .map(|session| self.project_session_context_usage_locked(&inner, session, rules_chars))
    }

    /// Replace the process-wide fallback model used by plain chat, workflows,
    /// and any request that does not carry an explicit model id.
    ///
    /// The desktop shell owns this value so every request path observes the
    /// same model. `None` clears the fallback; an explicit per-request model
    /// still wins in the normal resolver.
    pub(crate) fn set_active_model_id(&self, model: Option<String>) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_model = model;
    }

    /// Update the active session's `model` (and persist if durable) so a
    /// mid-session model switch from the composer aligns session state,
    /// bootstrap, and the next wire turn.
    pub(crate) fn set_active_session_model(&self, model: &str) {
        let target_session = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let target_id = inner
                .active_session
                .clone()
                .filter(|id| inner.sessions.contains_key(id))
                .or_else(|| {
                    inner
                        .sessions
                        .iter()
                        .max_by_key(|(_, session)| session.last_activity)
                        .map(|(id, _)| id.clone())
                });
            if let Some(ref sid) = target_id {
                if let Some(session) = inner.sessions.get_mut(sid) {
                    session.model = Some(model.to_owned());
                    session.updated_at = skarn_ai::now_millis();
                    if session.durable {
                        Some(sid.clone())
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(session_id) = target_session {
            self.flush_session(&session_id);
        }
    }
}
