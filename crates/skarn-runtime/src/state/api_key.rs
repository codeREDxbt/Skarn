use skarn_protocol::{
    ApiKeyStatusDto, ConnectResultDto, ConnectionStatus, FrontendEvent, ModelDto, ModelsDto,
    ProtocolErrorDto,
};
use url::Url;

use super::SkarnRuntime;

impl SkarnRuntime {
    pub async fn connect_api_key(
        &self,
        api_key: String,
        base_url: Option<String>,
        use_stored_key: bool,
    ) -> Result<ConnectResultDto, ProtocolErrorDto> {
        let engine = self.sessions();
        let trimmed_key = api_key.trim();
        let (candidate_key, supplied_new_key) = if !trimmed_key.is_empty() {
            (trimmed_key.to_string(), true)
        } else if use_stored_key {
            (engine.fetch_api_key()?, false)
        } else {
            return Err(ProtocolErrorDto {
                code: "invalid_api_key".into(),
                message: "API key cannot be empty.".into(),
                retryable: false,
                ..Default::default()
            });
        };

        let target_base_url = match base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(raw) => validate_provider_base_url(raw)?,
            None => engine.base_url(),
        };

        // Perform real model discovery before persisting credentials or reporting Connected.
        let client = skarn_ai::SkarnClient::new(&target_base_url, &candidate_key);
        let models = match client.list_models().await {
            Ok(models) if !models.is_empty() => models,
            Ok(_) => {
                return Err(crate::sessions::empty_catalog_protocol_error(
                    &target_base_url,
                ));
            }
            Err(err) => {
                return Err(crate::sessions::discovery_protocol_error(
                    &target_base_url,
                    &candidate_key,
                    &err,
                ));
            }
        };

        let previous_key = if supplied_new_key {
            engine.key_source().get().ok().flatten()
        } else {
            None
        };

        if supplied_new_key {
            engine.key_source().set(&candidate_key)?;
        }

        let mut models = models;
        let target_provider_id = skarn_ai::infer_provider_id(&target_base_url);
        for model in &mut models {
            engine.tool_capability_cache().apply_to_model(
                target_provider_id,
                &target_base_url,
                model,
            );
        }

        let active_model =
            crate::sessions::reconcile_catalog_active_model(engine.active_model_id(), &models);

        if let Err(err) = self.persist_skarn_connection(&target_base_url, active_model.clone()) {
            if supplied_new_key {
                match previous_key.as_deref() {
                    Some(old) => {
                        let _ = engine.key_source().set(old);
                    }
                    None => {
                        let _ = engine.key_source().delete();
                    }
                }
            }
            return Err(ProtocolErrorDto {
                code: "settings_persist_failed".into(),
                message: format!(
                    "Provider model discovery succeeded, but connection settings could not be saved: {err}"
                ),
                retryable: true,
                ..Default::default()
            });
        }

        engine.set_base_url(target_base_url.clone());
        engine.clear_capability_cache_for(&target_base_url);
        engine.set_last_connection_error(None);
        engine.set_models_and_connection(
            models.clone(),
            ConnectionStatus::Connected,
            active_model.clone(),
        );
        self.sync_discovered_active_model(active_model.as_deref());

        let log = self.event_log();
        let model_dtos = engine.models_dto();
        let discovered_dtos = engine.discovered_models_dto();

        log.record(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: model_dtos,
                discovered_models: discovered_dtos,
                active_model_id: active_model.clone(),
            }),
            None,
        );
        log.record(
            crate::sessions::status_changed_with_error(
                ConnectionStatus::Connected,
                &active_model,
                None,
            ),
            None,
        );
        let snapshot = self.bootstrap();
        log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);

        Ok(ConnectResultDto {
            connected: true,
            models_count: models.len(),
            active_model_id: active_model,
            base_url: target_base_url,
        })
    }

    pub async fn fetch_models(&self) -> Result<Vec<ModelDto>, ProtocolErrorDto> {
        let engine = self.sessions();
        let log = self.event_log();
        let base_url = engine.base_url();

        let api_key = match engine.fetch_api_key() {
            Ok(key) => key,
            Err(err) => {
                engine.set_connection(ConnectionStatus::Disconnected);
                engine.set_last_connection_error(Some(err.message.clone()));
                let active = engine.active_model_id();
                log.record(
                    crate::sessions::status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(err.message.clone()),
                    ),
                    None,
                );
                let snapshot = self.bootstrap();
                log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
                return Err(err);
            }
        };

        let client = skarn_ai::SkarnClient::new(&base_url, &api_key);
        let models = match client.list_models().await {
            Ok(models) if !models.is_empty() => models,
            Ok(_) => {
                let err = crate::sessions::empty_catalog_protocol_error(&base_url);
                engine.set_connection(ConnectionStatus::Disconnected);
                engine.set_last_connection_error(Some(err.message.clone()));
                let active = engine.active_model_id();
                log.record(
                    crate::sessions::status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(err.message.clone()),
                    ),
                    None,
                );
                let snapshot = self.bootstrap();
                log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
                return Err(err);
            }
            Err(cause) => {
                let err = crate::sessions::discovery_protocol_error(&base_url, &api_key, &cause);
                engine.set_connection(ConnectionStatus::Disconnected);
                engine.set_last_connection_error(Some(err.message.clone()));
                let active = engine.active_model_id();
                log.record(
                    crate::sessions::status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(err.message.clone()),
                    ),
                    None,
                );
                let snapshot = self.bootstrap();
                log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
                return Err(err);
            }
        };

        let mut models = models;
        engine.apply_cached_capabilities_to_models(&mut models);

        let active_model =
            crate::sessions::reconcile_catalog_active_model(engine.active_model_id(), &models);
        let _ = self.persist_skarn_connection(&base_url, active_model.clone());

        engine.clear_capability_cache_for(&base_url);
        engine.set_last_connection_error(None);
        engine.set_models_and_connection(models, ConnectionStatus::Connected, active_model.clone());
        self.sync_discovered_active_model(active_model.as_deref());

        let model_dtos = engine.models_dto();
        let discovered_dtos = engine.discovered_models_dto();

        log.record(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: model_dtos.clone(),
                discovered_models: discovered_dtos,
                active_model_id: active_model.clone(),
            }),
            None,
        );
        log.record(
            crate::sessions::status_changed_with_error(
                ConnectionStatus::Connected,
                &active_model,
                None,
            ),
            None,
        );
        let snapshot = self.bootstrap();
        log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);

        Ok(model_dtos)
    }

    pub fn disconnect_api_key(&self) -> Result<(), ProtocolErrorDto> {
        let engine = self.sessions();
        engine.key_source().delete()?;

        let base_url = engine.base_url();
        engine.clear_capability_cache_for(&base_url);
        engine.set_last_connection_error(None);
        engine.set_models_and_connection(Vec::new(), ConnectionStatus::Disconnected, None);
        let _ = self.set_active_model_state(None);
        self.sync_discovered_active_model(None);

        let log = self.event_log();
        log.record(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: Vec::new(),
                discovered_models: Vec::new(),
                active_model_id: None,
            }),
            None,
        );
        log.record(
            crate::sessions::status_changed_with_error(ConnectionStatus::Disconnected, &None, None),
            None,
        );

        Ok(())
    }

    pub fn api_key_status(&self) -> ApiKeyStatusDto {
        let engine = self.sessions();
        let base_url = engine.base_url();
        let active_model_id = engine.active_model_id();
        let connection = engine.connection();
        let mut last_error = engine.last_connection_error();

        let (has_key, source, key_hint) = if engine.key_source().is_test_override() {
            match engine.key_source().get() {
                Ok(Some(key)) => (true, "test_memory".to_string(), Some(mask_key(&key))),
                Ok(None) => (false, "none".to_string(), None),
                Err(err) => {
                    if last_error.is_none() {
                        last_error = Some(err.message);
                    }
                    (false, "keyring_error".to_string(), None)
                }
            }
        } else {
            let (keyring_res, keyring_err) = match skarn_settings::keyring::api_key_get() {
                Ok(Some(key)) => (
                    Some((true, "keyring".to_string(), Some(mask_key(&key)))),
                    None,
                ),
                Ok(None) => (None, None),
                Err(err) => (None, Some(err.to_string())),
            };
            if let Some(found) = keyring_res {
                found
            } else if let Some((env_key, var_name)) = skarn_settings::env_var_with_legacy_source(
                "SKARN_API_KEY",
                "SELORA_API_KEY", // skarn-v1-migration-compat
            ) {
                let trimmed = env_key.trim();
                let is_legacy_env = var_name == "SELORA_API_KEY"; // skarn-v1-migration-compat
                let label = if is_legacy_env {
                    "env: SELORA_API_KEY" // skarn-v1-migration-compat
                } else {
                    "env: SKARN_API_KEY"
                };
                (true, label.to_string(), Some(mask_key(trimmed)))
            } else if let Ok(env_key) = std::env::var("OPENAI_API_KEY") {
                let trimmed = env_key.trim();
                if !trimmed.is_empty() {
                    (
                        true,
                        "env: OPENAI_API_KEY".to_string(),
                        Some(mask_key(trimmed)),
                    )
                } else if let Some(err_msg) = keyring_err {
                    if last_error.is_none() {
                        last_error = Some(format!("The OS keyring could not be read: {err_msg}"));
                    }
                    (false, "keyring_error".to_string(), None)
                } else {
                    (false, "none".to_string(), None)
                }
            } else if let Some(err_msg) = keyring_err {
                if last_error.is_none() {
                    last_error = Some(format!("The OS keyring could not be read: {err_msg}"));
                }
                (false, "keyring_error".to_string(), None)
            } else {
                (false, "none".to_string(), None)
            }
        };

        ApiKeyStatusDto {
            connected: connection == ConnectionStatus::Connected,
            has_key,
            source,
            base_url,
            key_hint,
            active_model_id,
            last_error,
        }
    }
}

pub fn validate_provider_base_url(raw: &str) -> Result<String, ProtocolErrorDto> {
    let trimmed = raw.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err(ProtocolErrorDto {
            code: "invalid_base_url".into(),
            message: "Provider Gateway URL must start with http:// or https://".into(),
            retryable: false,
            ..Default::default()
        });
    }
    let parsed = Url::parse(trimmed).map_err(|err| ProtocolErrorDto {
        code: "invalid_base_url".into(),
        message: format!("Invalid Provider Gateway URL: {err}"),
        retryable: false,
        ..Default::default()
    })?;
    if parsed.host_str().is_none() {
        return Err(ProtocolErrorDto {
            code: "invalid_base_url".into(),
            message: "Provider Gateway URL must include a valid host.".into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(trimmed.to_string())
}

pub(super) fn mask_key(key: &str) -> String {
    let char_count = key.chars().count();
    if char_count > 8 {
        let prefix: String = key.chars().take(4).collect();
        let suffix: String = key.chars().skip(char_count - 4).collect();
        format!("{prefix}••••{suffix}")
    } else {
        "••••".to_string()
    }
}
