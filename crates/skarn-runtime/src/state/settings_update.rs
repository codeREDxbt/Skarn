use std::path::Path;

use skarn_protocol::{
    BootstrapState, CommandResultDto, CustomAuthHeaderModeDto, FrontendCommand, FrontendEvent,
    GeminiTierModeDto, ProtocolErrorDto, RequestId, SettingsPatchDto,
};

use super::decision_helpers::{
    laya_profile_from_dto, normalize_provider_order, run_blocking_async,
    validate_decision_endpoint_url,
};
use super::settings_helpers::{
    is_loopback_base_url, is_ollama_base_url, load_workspace_overrides,
    normalize_provider_harness_id, plane_binaries_from_dto, save_workspace_overrides,
    validate_harness_model_id, validate_keybind_patch,
};
use super::SkarnRuntime;

impl SkarnRuntime {
    /// Apply a validated settings patch through the one persistence seam:
    /// load the full file (so every other section survives), write the new
    /// values atomically, refresh the in-memory view, then publish a
    /// `BootstrapState` event so every consumer re-reads.
    ///
    /// Invalid input is rejected before either disk or memory is touched.
    /// Editor values are range-checked against the skarn-settings
    /// constants, and each keybind must parse with the same grammar the
    /// frontend's keymap uses; accepted keybinds are stored canonically.
    pub fn apply_settings_update(
        &self,
        patch: SettingsPatchDto,
        request_id: Option<skarn_protocol::RequestId>,
    ) -> Result<BootstrapState, ProtocolErrorDto> {
        if patch.reduced_motion.is_none()
            && patch.theme.is_none()
            && patch.editor_font_size.is_none()
            && patch.editor_tab_size.is_none()
            && patch.editor_word_wrap.is_none()
            && patch.keybind_command_palette.is_none()
            && patch.keybind_fuzzy_find.is_none()
            && patch.keybind_toggle_chat.is_none()
            && patch.keybind_save.is_none()
            && patch.check_for_updates.is_none()
            && patch.disabled_providers.is_none()
            && patch.workspace_trusted.is_none()
            && patch.local_only.is_none()
            && patch.workspace_local_only.is_none()
            && patch.clear_workspace_local_only.is_none()
            && patch.decision_providers.is_none()
            && patch.plane_binaries.is_none()
            && patch.plane_install_root.is_none()
            && patch.last_execution_plane.is_none()
            && patch.startup_mode.is_none()
        {
            return Err(ProtocolErrorDto {
                code: "invalid_settings_patch".into(),
                message: "Settings update must change at least one field.".into(),
                retryable: false,
                ..Default::default()
            });
        }

        let theme = match patch.theme.as_deref() {
            Some(raw) => {
                let theme = raw.trim();
                match theme {
                    "skarn-dark" | "galaxy" | "dark" | "space-black" | "light" | "system" => {
                        Some(theme.to_owned())
                    }
                    "selora-dark" => Some("skarn-dark".to_owned()), // skarn-v1-migration-compat
                    _ => return Err(ProtocolErrorDto {
                        code: "invalid_settings_theme".into(),
                        message:
                            "Theme must be one of: skarn-dark, galaxy, dark, space-black, light, system."
                                .into(),
                        retryable: false,
                        ..Default::default()
                    }),
                }
            }
            None => None,
        };

        if let Some(font_size) = patch.editor_font_size {
            if !(skarn_settings::EDITOR_FONT_SIZE_MIN..=skarn_settings::EDITOR_FONT_SIZE_MAX)
                .contains(&font_size)
            {
                return Err(ProtocolErrorDto {
                    code: "invalid_settings_editor".into(),
                    message: format!(
                        "Editor font size must be between {} and {} px.",
                        skarn_settings::EDITOR_FONT_SIZE_MIN,
                        skarn_settings::EDITOR_FONT_SIZE_MAX
                    ),
                    retryable: false,
                    ..Default::default()
                });
            }
        }
        if let Some(tab_size) = patch.editor_tab_size {
            if !(skarn_settings::EDITOR_TAB_SIZE_MIN..=skarn_settings::EDITOR_TAB_SIZE_MAX)
                .contains(&tab_size)
            {
                return Err(ProtocolErrorDto {
                    code: "invalid_settings_editor".into(),
                    message: format!(
                        "Editor tab size must be between {} and {}.",
                        skarn_settings::EDITOR_TAB_SIZE_MIN,
                        skarn_settings::EDITOR_TAB_SIZE_MAX
                    ),
                    retryable: false,
                    ..Default::default()
                });
            }
        }

        let command_palette =
            validate_keybind_patch(patch.keybind_command_palette.as_deref(), "command palette")?;
        let fuzzy_find = validate_keybind_patch(patch.keybind_fuzzy_find.as_deref(), "fuzzy find")?;
        let toggle_chat =
            validate_keybind_patch(patch.keybind_toggle_chat.as_deref(), "toggle chat")?;
        let save = validate_keybind_patch(patch.keybind_save.as_deref(), "save")?;

        // Settings > Providers: reject an unknown provider id before disk or
        // memory is touched, then store the known ids deduplicated in the
        // user's order. An empty list is valid and re-enables every provider.
        let disabled_providers = match patch.disabled_providers.as_ref() {
            Some(ids) => {
                let mut kept: Vec<String> = Vec::with_capacity(ids.len());
                for id in ids {
                    if !skarn_settings::is_known_provider(id) {
                        return Err(ProtocolErrorDto {
                            code: "invalid_settings_providers".into(),
                            message: format!(
                                "Unknown provider id \"{id}\". Known providers: {}.",
                                skarn_settings::KNOWN_PROVIDER_IDS.join(", ")
                            ),
                            retryable: false,
                            ..Default::default()
                        });
                    }
                    if !kept.iter().any(|seen| seen == id) {
                        kept.push(id.clone());
                    }
                }
                Some(kept)
            }
            None => None,
        };

        let next_last_execution_plane = match patch.last_execution_plane.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else {
                    let parsed =
                        skarn_protocol::PlaneId::new(trimmed.to_owned()).map_err(|_| {
                            ProtocolErrorDto::new(
                                "invalid_settings_plane",
                                "Execution plane id is invalid.",
                                false,
                            )
                        })?;
                    Some(Some(parsed.as_str().to_owned()))
                }
            }
            None => None,
        };

        let _settings_io = self
            .settings_io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut settings = self
            .layout_store
            .load_settings()
            .map_err(|error| ProtocolErrorDto {
                code: "settings_load_failed".into(),
                message: format!("Failed to load settings: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        if let Some(reduced_motion) = patch.reduced_motion {
            settings.ui.reduce_motion = reduced_motion;
        }
        if let Some(theme) = theme {
            settings.ui.theme = theme;
        }
        if let Some(font_size) = patch.editor_font_size {
            settings.editor.font_size = font_size;
        }
        if let Some(tab_size) = patch.editor_tab_size {
            settings.editor.tab_size = tab_size;
        }
        if let Some(word_wrap) = patch.editor_word_wrap {
            settings.editor.word_wrap = word_wrap;
        }
        if let Some(binding) = command_palette {
            settings.keybinds.command_palette = binding;
        }
        if let Some(binding) = fuzzy_find {
            settings.keybinds.fuzzy_find = binding;
        }
        if let Some(binding) = toggle_chat {
            settings.keybinds.toggle_chat = binding;
        }
        if let Some(binding) = save {
            settings.keybinds.save = binding;
        }
        if let Some(check) = patch.check_for_updates {
            settings.ui.check_for_updates = check;
        }
        if (patch.workspace_local_only.is_some()
            || patch.clear_workspace_local_only == Some(true)
            || patch.decision_providers.as_ref().is_some_and(|dp| {
                dp.workspace_provider_order.is_some()
                    || dp.clear_workspace_provider_order == Some(true)
            }))
            && self.current_workspace_id().is_none()
        {
            return Err(Self::no_workspace_error());
        }
        let mut decision_changed = patch.local_only.is_some()
            || patch.workspace_local_only.is_some()
            || patch.clear_workspace_local_only == Some(true);
        if let Some(ref dp) = patch.decision_providers {
            if let Some(ref url) = dp.jev_base_url {
                settings.decision_providers.jev_base_url =
                    validate_decision_endpoint_url(url, "Jev")?;
            }
            if let Some(ref url) = dp.gemini_base_url {
                settings.decision_providers.gemini_base_url =
                    validate_decision_endpoint_url(url, "Gemini")?;
            }
            if let Some(ref url) = dp.custom_endpoint_url {
                let trimmed = url.trim();
                if trimmed.is_empty() {
                    settings.decision_providers.custom_endpoint_url = String::new();
                } else {
                    settings.decision_providers.custom_endpoint_url =
                        validate_decision_endpoint_url(trimmed, "Custom")?;
                }
            }
            if let Some(ref order) = dp.provider_order {
                settings.decision_providers.provider_order = normalize_provider_order(order)?;
            }
            if let Some(profile) = dp.laya_profile {
                settings.decision_providers.laya_profile = laya_profile_from_dto(profile);
            }
            if let Some(enabled) = dp.laya_enabled {
                settings.decision_providers.laya_enabled = enabled;
            }
            if let Some(enabled) = dp.jev_enabled {
                settings.decision_providers.jev_enabled = enabled;
            }
            if let Some(ref model) = dp.jev_model {
                let trimmed = model.trim();
                if trimmed.is_empty() {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_model".into(),
                        message: "Jev model id cannot be empty.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                settings.decision_providers.jev_model = trimmed.to_owned();
            }
            if let Some(enabled) = dp.gemini_enabled {
                settings.decision_providers.gemini_enabled = enabled;
            }
            if let Some(ref model) = dp.gemini_model {
                let trimmed = model.trim();
                if trimmed.is_empty() {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_model".into(),
                        message: "Gemini model id cannot be empty.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                settings.decision_providers.gemini_model = trimmed.to_owned();
            }
            if let Some(mode) = dp.gemini_tier_mode {
                settings.decision_providers.gemini_tier_mode = match mode {
                    GeminiTierModeDto::Free => skarn_settings::GeminiTierMode::Free,
                    GeminiTierModeDto::Paid => skarn_settings::GeminiTierMode::Paid,
                };
            }
            if let Some(ack) = dp.gemini_free_tier_acknowledged {
                settings.decision_providers.gemini_free_tier_acknowledged = ack;
            }
            if let Some(enabled) = dp.custom_enabled {
                settings.decision_providers.custom_enabled = enabled;
            }
            if let Some(ref model) = dp.custom_model_id {
                settings.decision_providers.custom_model_id = model.trim().to_owned();
            }
            if let Some(mode) = dp.custom_auth_header_mode {
                settings.decision_providers.custom_auth_header_mode = match mode {
                    CustomAuthHeaderModeDto::Bearer => skarn_settings::CustomAuthHeaderMode::Bearer,
                    CustomAuthHeaderModeDto::XApiKey => {
                        skarn_settings::CustomAuthHeaderMode::XApiKey
                    }
                };
            }
            decision_changed = true;
        }
        if let Some(ref raw_root) = patch.plane_install_root {
            let sanitized = skarn_settings::sanitize_plane_install_root(Some(raw_root.as_str()));
            if let Some(ref path_str) = sanitized {
                if !Path::new(path_str).is_absolute() {
                    return Err(ProtocolErrorDto::new(
                        "invalid_install_dir",
                        "Install directory must be an absolute path.",
                        false,
                    ));
                }
            }
            settings.plane_install_root = sanitized;
        }
        let mut pending_overrides = None;
        if let Some(trusted) = patch.workspace_trusted {
            settings.agent.workspace_trusted = trusted;
            if let Some(root) = self.workspace_root_path() {
                if trusted {
                    settings.trust_workspace(&root);
                } else {
                    settings.revoke_workspace_trust(&root);
                }
            }
        }
        if let Some(local_only) = patch.local_only {
            settings.agent.local_only = local_only;
        }
        if let Some(ws_id) = self.current_workspace_id() {
            let mut overrides = load_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id);
            let mut write_override = false;
            if patch.clear_workspace_local_only == Some(true) {
                overrides.local_only = None;
                write_override = true;
            } else if let Some(ws_local_only) = patch.workspace_local_only {
                overrides.local_only = Some(ws_local_only);
                write_override = true;
            }
            if let Some(ref dp) = patch.decision_providers {
                if dp.clear_workspace_provider_order == Some(true) {
                    overrides.provider_order = None;
                    write_override = true;
                } else if let Some(ref ws_order) = dp.workspace_provider_order {
                    let normalized = normalize_provider_order(ws_order)?;
                    overrides.provider_order = Some(normalized);
                    write_override = true;
                }
            }
            if write_override {
                save_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id, &overrides)
                    .map_err(|error| ProtocolErrorDto {
                        code: "settings_save_failed".into(),
                        message: format!("Failed to save workspace override: {error}"),
                        retryable: true,
                        ..Default::default()
                    })?;
                pending_overrides = Some(overrides);
            }
        }
        if let Some(disabled) = disabled_providers {
            settings.skarn.disabled_providers = disabled;
        }
        let plane_binaries_changed = patch.plane_binaries.is_some();
        if let Some(ref overrides_dto) = patch.plane_binaries {
            settings.plane_binaries = plane_binaries_from_dto(overrides_dto);
        }
        if let Some(last_plane) = next_last_execution_plane {
            settings.last_execution_plane = last_plane;
        }
        if let Some(mode) = patch.startup_mode {
            settings.startup_mode = mode;
        }
        self.layout_store
            .save_settings(&settings)
            .map_err(|error| {
                self.record_settings_save_warning(&error);
                ProtocolErrorDto {
                    code: "settings_save_failed".into(),
                    message: format!("Failed to save settings: {error}"),
                    retryable: true,
                    ..Default::default()
                }
            })?;
        self.clear_settings_save_warning();
        // Publish live permissions only after validation and persistence succeed.
        if let Some(trusted) = patch.workspace_trusted {
            self.trust.set_trusted(trusted);
            if !trusted {
                self.sessions.revoke_live_trust();
                self.reset_lsp();
            }
        }
        if let Some(local_only) = patch.local_only {
            self.trust.set_global_local_only(local_only);
        }
        if let Some(overrides) = pending_overrides {
            self.trust.set_workspace_local_only(overrides.local_only);
            self.sessions
                .set_workspace_provider_order(overrides.provider_order);
        }
        drop(_settings_io);
        if let Some(mode) = patch.startup_mode {
            *self
                .startup_mode
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = mode;
        }

        if plane_binaries_changed {
            self.sessions
                .planes()
                .apply_binary_overrides(&settings.plane_binaries);
            self.plane_updater
                .set_user_binary_overrides(&settings.plane_binaries);
            self.plane_updater
                .probe_local_plane_versions(self.event_log());
        }

        self.sessions
            .set_decision_settings(settings.decision_providers.clone());
        self.sync_decision_settings_view(&settings);

        if decision_changed {
            let status = self.decision_provider_status(false);
            self.record_event(
                FrontendEvent::DecisionProviderStatusChanged(status),
                request_id.clone(),
            );
        }

        if let Some(trusted) = patch.workspace_trusted {
            if let Some(root) = self.workspace_root_path() {
                let rules_dto = self.sessions.load_and_cache_rules(&root, trusted);
                self.record_event(FrontendEvent::RulesLoaded(rules_dto), request_id.clone());
            }
        }

        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
            request_id,
        );
        Ok(snapshot)
    }

    pub(super) fn dispatch_provider_model_command(
        &self,
        command: FrontendCommand,
        request_id: RequestId,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        match command {
            FrontendCommand::SetProviderEnabledModels {
                provider_id,
                model_ids,
            } => {
                let provider_id = normalize_provider_harness_id(&provider_id)?;
                let mut cleaned: Vec<String> = Vec::with_capacity(model_ids.len());
                for raw in &model_ids {
                    let id = validate_harness_model_id(raw)?;
                    if !cleaned.iter().any(|seen| seen.eq_ignore_ascii_case(&id)) {
                        cleaned.push(id);
                    }
                }
                let mut settings =
                    self.layout_store
                        .load_settings()
                        .map_err(|error| ProtocolErrorDto {
                            code: "settings_load_failed".into(),
                            message: format!("Failed to load settings: {error}"),
                            retryable: true,
                            ..Default::default()
                        })?;
                let entry = settings
                    .skarn
                    .provider_models
                    .entry(provider_id)
                    .or_default();
                entry.enabled_models = cleaned;
                if entry.enabled_models.is_empty() && entry.custom_models.is_empty() {
                    settings.skarn.provider_models.retain(|_, cfg| {
                        !cfg.enabled_models.is_empty() || !cfg.custom_models.is_empty()
                    });
                }
                self.layout_store
                    .save_settings(&settings)
                    .map_err(|error| {
                        self.record_settings_save_warning(&error);
                        ProtocolErrorDto {
                            code: "settings_save_failed".into(),
                            message: format!("Failed to save settings: {error}"),
                            retryable: true,
                            ..Default::default()
                        }
                    })?;
                self.clear_settings_save_warning();
                self.sessions
                    .set_provider_models(settings.skarn.provider_models.clone());
                self.sync_decision_settings_view(&settings);
                self.publish_models_and_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::AddCustomProviderModel {
                provider_id,
                model_id,
            } => {
                let provider_id = normalize_provider_harness_id(&provider_id)?;
                let model_id = validate_harness_model_id(&model_id)?;
                let mut settings =
                    self.layout_store
                        .load_settings()
                        .map_err(|error| ProtocolErrorDto {
                            code: "settings_load_failed".into(),
                            message: format!("Failed to load settings: {error}"),
                            retryable: true,
                            ..Default::default()
                        })?;
                let entry = settings
                    .skarn
                    .provider_models
                    .entry(provider_id)
                    .or_default();
                if !entry
                    .custom_models
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&model_id))
                {
                    entry.custom_models.push(model_id.clone());
                }
                if !entry.enabled_models.is_empty()
                    && !entry
                        .enabled_models
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(&model_id))
                {
                    entry.enabled_models.push(model_id);
                }
                self.layout_store
                    .save_settings(&settings)
                    .map_err(|error| {
                        self.record_settings_save_warning(&error);
                        ProtocolErrorDto {
                            code: "settings_save_failed".into(),
                            message: format!("Failed to save settings: {error}"),
                            retryable: true,
                            ..Default::default()
                        }
                    })?;
                self.clear_settings_save_warning();
                self.sessions
                    .set_provider_models(settings.skarn.provider_models.clone());
                self.sync_decision_settings_view(&settings);
                self.publish_models_and_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RemoveCustomProviderModel {
                provider_id,
                model_id,
            } => {
                let provider_id = normalize_provider_harness_id(&provider_id)?;
                let model_id = validate_harness_model_id(&model_id)?;
                let mut settings =
                    self.layout_store
                        .load_settings()
                        .map_err(|error| ProtocolErrorDto {
                            code: "settings_load_failed".into(),
                            message: format!("Failed to load settings: {error}"),
                            retryable: true,
                            ..Default::default()
                        })?;
                if let Some(entry) = settings.skarn.provider_models.get_mut(&provider_id) {
                    entry
                        .custom_models
                        .retain(|existing| !existing.eq_ignore_ascii_case(&model_id));
                    entry
                        .enabled_models
                        .retain(|existing| !existing.eq_ignore_ascii_case(&model_id));
                }
                settings.skarn.provider_models.retain(|_, cfg| {
                    !cfg.enabled_models.is_empty() || !cfg.custom_models.is_empty()
                });
                self.layout_store
                    .save_settings(&settings)
                    .map_err(|error| {
                        self.record_settings_save_warning(&error);
                        ProtocolErrorDto {
                            code: "settings_save_failed".into(),
                            message: format!("Failed to save settings: {error}"),
                            retryable: true,
                            ..Default::default()
                        }
                    })?;
                self.clear_settings_save_warning();
                self.sessions
                    .set_provider_models(settings.skarn.provider_models.clone());
                self.sync_decision_settings_view(&settings);
                self.publish_models_and_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ProbeModelToolSupport {
                provider_id,
                model_id,
            } => {
                let provider_id = normalize_provider_harness_id(&provider_id)?;
                let model_id = validate_harness_model_id(&model_id)?;
                let base_url = self.sessions.base_url();
                if self.trust.effective_local_only() && !is_loopback_base_url(&base_url) {
                    return Err(ProtocolErrorDto {
                        code: "local_only_blocked".into(),
                        message: "Live tool probing of remote provider endpoints is blocked by local_only privacy mode; disable local_only to probe cloud endpoints.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                let api_key = match self.sessions.fetch_api_key() {
                    Ok(key) => key,
                    Err(err)
                        if err.code == "not_connected"
                            && (provider_id == "ollama" || is_ollama_base_url(&base_url)) =>
                    {
                        String::new()
                    }
                    Err(err) => return Err(err),
                };
                let client = skarn_ai::SkarnClient::new(&base_url, &api_key);
                let probe_model_id = model_id.clone();
                let outcome = run_blocking_async(async move {
                    client.probe_tool_capability(&probe_model_id).await
                })
                .map_err(|err| crate::sessions::to_protocol_error(&err, &api_key))?;

                match outcome {
                    skarn_ai::ToolProbeOutcome::Supported => {
                        self.sessions.tool_capability_cache().record_provider_probe(
                            &provider_id,
                            &base_url,
                            &model_id,
                            crate::sessions::CachedCapabilityEntry::Supported,
                        );
                        self.sessions.update_catalog_tool_capability(
                            &model_id,
                            skarn_ai::ToolCapability::Supported,
                        );
                        self.publish_models_and_bootstrap(Some(request_id));
                        Ok(CommandResultDto::Ack(self.command_ack()))
                    }
                    skarn_ai::ToolProbeOutcome::Unsupported(reason) => {
                        let msg = format!(
                            "Model '{}' does not support tool calling: {}",
                            model_id, reason
                        );
                        self.sessions.tool_capability_cache().record_provider_probe(
                            &provider_id,
                            &base_url,
                            &model_id,
                            crate::sessions::CachedCapabilityEntry::Unsupported(msg),
                        );
                        self.sessions.update_catalog_tool_capability(
                            &model_id,
                            skarn_ai::ToolCapability::Unsupported,
                        );
                        self.publish_models_and_bootstrap(Some(request_id));
                        Ok(CommandResultDto::Ack(self.command_ack()))
                    }
                    skarn_ai::ToolProbeOutcome::Inconclusive(reason) => {
                        if reason.contains("HTTP 404") {
                            let msg = format!(
                                "Model '{}' does not support chat/tool completions at this endpoint (HTTP 404).",
                                model_id
                            );
                            self.sessions.tool_capability_cache().record_provider_probe(
                                &provider_id,
                                &base_url,
                                &model_id,
                                crate::sessions::CachedCapabilityEntry::Unsupported(msg),
                            );
                            self.sessions.update_catalog_tool_capability(
                                &model_id,
                                skarn_ai::ToolCapability::Unsupported,
                            );
                            self.publish_models_and_bootstrap(Some(request_id));
                            Ok(CommandResultDto::Ack(self.command_ack()))
                        } else {
                            Err(ProtocolErrorDto {
                                code: "model_capability_unknown".into(),
                                message: reason,
                                retryable: true,
                                ..Default::default()
                            })
                        }
                    }
                }
            }
            other => Err(crate::adapter::unsupported(&other)),
        }
    }
}
