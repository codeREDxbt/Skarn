use crate::state::DesktopState;
use skarn_protocol::{
    ApiKeyStatusDto, BootstrapState, CommandResultDto, ConnectResultDto, EventEnvelope,
    FrontendCommand, FrontendEvent, ModelDto, ProtocolErrorDto, RequestEnvelope, SettingsPatchDto,
    PROTOCOL_VERSION,
};

async fn offload<T, F>(work: F) -> Result<T, ProtocolErrorDto>
where
    F: FnOnce() -> Result<T, ProtocolErrorDto> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|cause| ProtocolErrorDto {
            code: "command_task_failed".into(),
            message: format!("The command task could not be joined: {cause}"),
            retryable: true,
            ..Default::default()
        })?
}

fn bootstrap_snapshot(
    state: &DesktopState,
    protocol_version: u32,
) -> Result<BootstrapState, ProtocolErrorDto> {
    if protocol_version != PROTOCOL_VERSION {
        return Err(ProtocolErrorDto {
            code: "protocol_version_mismatch".into(),
            message: "Unsupported protocol version.".into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(state.bootstrap())
}

#[tauri::command]
pub async fn get_bootstrap_state(
    protocol_version: u32,
    state: tauri::State<'_, DesktopState>,
) -> Result<BootstrapState, ProtocolErrorDto> {
    let state = state.inner().clone();
    offload(move || bootstrap_snapshot(&state, protocol_version)).await
}

#[tauri::command]
pub async fn get_agents_snapshot(
    protocol_version: u32,
    state: tauri::State<'_, DesktopState>,
) -> Result<skarn_protocol::AgentsSnapshotDto, ProtocolErrorDto> {
    let state = state.inner().clone();
    offload(move || {
        if protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolErrorDto {
                code: "protocol_version_mismatch".into(),
                message: "Unsupported protocol version.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        Ok(state.agents_snapshot())
    })
    .await
}

#[tauri::command]
pub async fn pick_folder() -> Result<Option<String>, ProtocolErrorDto> {
    let picked = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Open Folder in Skarn")
            .pick_folder()
    })
    .await
    .map_err(|cause| ProtocolErrorDto {
        code: "picker_failed".into(),
        message: format!("Folder picker failed: {cause}"),
        retryable: true,
        ..Default::default()
    })?;
    Ok(picked.map(|path| path.to_string_lossy().to_string()))
}

#[tauri::command]
pub async fn dispatch_command(
    envelope: RequestEnvelope<FrontendCommand>,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<CommandResultDto, ProtocolErrorDto> {
    let state = state.inner().clone();
    offload(move || state.dispatch_result(&app, envelope)).await
}

#[tauri::command]
pub async fn update_settings(
    patch: SettingsPatchDto,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<BootstrapState, ProtocolErrorDto> {
    let state = state.inner().clone();
    offload(move || state.apply_settings_update(&app, patch, None)).await
}

#[tauri::command]
pub fn frontend_ready() {
    crate::log_boot("frontend bootstrap ready");
}

#[tauri::command]
pub async fn get_events_after(
    after_sequence: u64,
    state: tauri::State<'_, DesktopState>,
) -> Result<Vec<EventEnvelope<FrontendEvent>>, ProtocolErrorDto> {
    let state = state.inner().clone();
    offload(move || Ok(state.events_after(after_sequence))).await
}

pub(crate) async fn connect_api_key_inner<R: tauri::Runtime>(
    state: &DesktopState,
    app: &tauri::AppHandle<R>,
    api_key: String,
    base_url: Option<String>,
    use_stored_key: bool,
) -> Result<ConnectResultDto, ProtocolErrorDto> {
    state
        .connect_api_key(app, api_key, base_url, use_stored_key)
        .await
}

#[tauri::command]
pub async fn connect_api_key(
    api_key: String,
    base_url: Option<String>,
    use_stored_key: Option<bool>,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<ConnectResultDto, ProtocolErrorDto> {
    connect_api_key_inner(
        state.inner(),
        &app,
        api_key,
        base_url,
        use_stored_key.unwrap_or(false),
    )
    .await
}

pub(crate) async fn fetch_models_inner<R: tauri::Runtime>(
    state: &DesktopState,
    app: &tauri::AppHandle<R>,
) -> Result<Vec<ModelDto>, ProtocolErrorDto> {
    state.fetch_models(app).await
}

#[tauri::command]
pub async fn fetch_models(
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<Vec<ModelDto>, ProtocolErrorDto> {
    fetch_models_inner(state.inner(), &app).await
}

#[tauri::command]
pub async fn disconnect_api_key(
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<(), ProtocolErrorDto> {
    let state = state.inner().clone();
    offload(move || state.disconnect_api_key(&app)).await
}

#[tauri::command]
pub async fn get_api_key_status(
    state: tauri::State<'_, DesktopState>,
) -> Result<ApiKeyStatusDto, ProtocolErrorDto> {
    let state = state.inner().clone();
    offload(move || Ok(state.api_key_status())).await
}

#[cfg(test)]
pub(crate) fn api_key_status(state: &DesktopState) -> ApiKeyStatusDto {
    state.api_key_status()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skarn_protocol::{CoreInstanceId, RequestId, SurfaceId, WorkspaceId};

    fn test_state() -> DesktopState {
        DesktopState::with_settings(skarn_settings::Settings::default())
    }

    fn mock_app_handle() -> tauri::AppHandle<tauri::test::MockRuntime> {
        tauri::test::mock_app().handle().clone()
    }

    fn envelope(
        state: &DesktopState,
        payload: FrontendCommand,
    ) -> RequestEnvelope<FrontendCommand> {
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(WorkspaceId::new("no-workspace").expect("valid id")),
            core_instance_id: Some(state.core_instance_id()),
            request_id: RequestId::new("request-1").expect("valid id"),
            session_id: None,
            payload,
        }
    }

    #[test]
    fn dispatch_offload_returns_the_same_bootstrap() {
        let state = test_state();
        let app = mock_app_handle();
        let request = envelope(&state, FrontendCommand::GetBootstrapState);

        let inline = state
            .dispatch(&app, request.clone())
            .expect("inline dispatch");
        let offloaded = tauri::async_runtime::block_on(offload({
            let state = state.clone();
            let app = app.clone();
            move || state.dispatch(&app, request)
        }))
        .expect("offloaded dispatch");

        assert_eq!(offloaded, inline);
        assert_eq!(offloaded.protocol_version, PROTOCOL_VERSION);
        assert_eq!(offloaded.snapshot_sequence, inline.snapshot_sequence);
    }

    #[test]
    fn dispatch_offload_preserves_the_typed_error() {
        let state = test_state();
        let app = mock_app_handle();
        let mut request = envelope(&state, FrontendCommand::GetBootstrapState);
        request.core_instance_id = Some(CoreInstanceId::new("core_stale").expect("valid id"));

        let inline = state
            .dispatch(&app, request.clone())
            .expect_err("a stale core instance is rejected");
        let offloaded = tauri::async_runtime::block_on(offload({
            let state = state.clone();
            let app = app.clone();
            move || state.dispatch(&app, request)
        }))
        .expect_err("a stale core instance is rejected off-thread");

        assert_eq!(offloaded, inline);
        assert_eq!(offloaded.code, "stale_core_instance");
    }

    #[test]
    fn bootstrap_offload_keeps_the_version_gate_and_the_snapshot() {
        let state = test_state();

        let mismatch = tauri::async_runtime::block_on(offload({
            let state = state.clone();
            move || bootstrap_snapshot(&state, PROTOCOL_VERSION + 1)
        }))
        .expect_err("an unsupported protocol version is rejected");
        assert_eq!(mismatch.code, "protocol_version_mismatch");

        let snapshot = tauri::async_runtime::block_on(offload({
            let state = state.clone();
            move || bootstrap_snapshot(&state, PROTOCOL_VERSION)
        }))
        .expect("bootstrap");
        assert_eq!(snapshot, state.bootstrap());
    }

    #[test]
    fn events_after_offload_replays_the_recorded_log() {
        let state = test_state();
        let app = mock_app_handle();
        state
            .dispatch(
                &app,
                envelope(
                    &state,
                    FrontendCommand::ToggleSurface {
                        surface: SurfaceId::Agent,
                    },
                ),
            )
            .expect("toggle dispatch");

        let inline = state.events_after(0);
        let offloaded = tauri::async_runtime::block_on(offload({
            let state = state.clone();
            move || Ok::<_, ProtocolErrorDto>(state.events_after(0))
        }))
        .expect("replay");

        assert_eq!(offloaded, inline);
        assert_eq!(offloaded.len(), 1);
    }

    #[tokio::test]
    async fn connect_api_key_failed_discovery_preserves_state_and_never_reports_connected() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server_fail = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(401).set_body_string("Invalid API key"))
            .mount(&server_fail)
            .await;

        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let key_slot = std::sync::Arc::new(std::sync::Mutex::new(Ok(None)));
        let state = DesktopState::from_settings_path_with_mutable_key(
            settings_path,
            std::sync::Arc::clone(&key_slot),
        );
        let app = mock_app_handle();

        let bad_key = "nvapi-secret-must-not-appear-9999";
        let err = connect_api_key_inner(
            &state,
            &app,
            bad_key.into(),
            Some(format!("{}/v1", server_fail.uri())),
            false,
        )
        .await
        .expect_err("failed discovery must fail connect");
        assert_eq!(err.code, "model_discovery_failed");
        assert!(!err.message.contains(bad_key));
        assert!(!api_key_status(&state).connected);
        assert!(state.sessions().catalog_models().is_empty());
        assert!(key_slot.lock().unwrap().as_ref().unwrap().is_none());

        let server_ok = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": "list",
                "data": [
                    { "id": "first/model", "object": "model", "created": 1, "owned_by": "test" },
                    { "id": "mistralai/mistral-large-4-1t-a52b", "object": "model", "created": 1, "owned_by": "mistralai" }
                ]
            })))
            .mount(&server_ok)
            .await;

        let good_key = "nvapi-good-key-1234";
        let ok = connect_api_key_inner(
            &state,
            &app,
            good_key.into(),
            Some(format!("{}/v1", server_ok.uri())),
            false,
        )
        .await
        .expect("discovery succeeds");
        assert!(ok.connected);
        assert_eq!(ok.models_count, 2);
        assert_eq!(
            ok.active_model_id.as_deref(),
            Some("mistralai/mistral-large-4-1t-a52b")
        );

        let server_empty = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": "list",
                "data": []
            })))
            .mount(&server_empty)
            .await;
        let second_err = connect_api_key_inner(
            &state,
            &app,
            "nvapi-second-attempt".into(),
            Some(format!("{}/v1", server_empty.uri())),
            false,
        )
        .await
        .expect_err("empty catalog fails discovery");
        assert_eq!(second_err.code, "model_discovery_failed");
        assert_eq!(
            key_slot.lock().unwrap().as_ref().unwrap().as_deref(),
            Some(good_key)
        );
        assert_eq!(state.sessions().catalog_models().len(), 2);
        assert_eq!(
            state.sessions().active_model_id().as_deref(),
            Some("mistralai/mistral-large-4-1t-a52b")
        );
    }

    #[tokio::test]
    async fn refresh_preserves_missing_selection_as_unavailable_and_boot_probe_stays_quiet() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": "list",
                "data": [
                    { "id": "first/model", "object": "model", "created": 1, "owned_by": "test" },
                    { "id": "mistralai/mistral-large-4-1t-a52b", "object": "model", "created": 1, "owned_by": "mistralai" }
                ]
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": "list",
                "data": [
                    { "id": "first/model", "object": "model", "created": 1, "owned_by": "test" }
                ]
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(503).set_body_string("gateway outage"))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let key_slot = std::sync::Arc::new(std::sync::Mutex::new(Ok(None)));
        let state = DesktopState::from_settings_path_with_mutable_key(settings_path, key_slot);
        let app = mock_app_handle();

        connect_api_key_inner(
            &state,
            &app,
            "nvapi-refresh-key".into(),
            Some(format!("{}/v1", server.uri())),
            false,
        )
        .await
        .expect("initial connect");

        let refreshed = fetch_models_inner(&state, &app)
            .await
            .expect("refresh succeeds");
        assert_eq!(refreshed.len(), 1);
        assert_eq!(
            state.sessions().active_model_id().as_deref(),
            Some("mistralai/mistral-large-4-1t-a52b")
        );
        let dispatch_err = state
            .sessions()
            .resolve_model_for_dispatch(None)
            .expect_err("disappeared model must fail with unavailable");
        assert_eq!(dispatch_err.code, "model_unavailable");

        let events_before = state.events_after(0).len();
        state.run_boot_probe(app.clone()).await;
        assert!(!api_key_status(&state).connected);
        assert!(api_key_status(&state).last_error.is_some());
        let new_events = state.events_after(events_before as u64);
        assert!(
            !new_events
                .iter()
                .any(|e| matches!(e.payload, FrontendEvent::Toast(_))),
            "boot probe failure must not emit toast spam"
        );
    }

    #[tokio::test]
    async fn api_key_env_prefers_skarn_over_legacy_and_reports_keyring_error() {
        // skarn-v1-migration-compat
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let key_slot = std::sync::Arc::new(std::sync::Mutex::new(Err(ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "The OS keyring could not be read: simulated vault failure".into(),
            retryable: true,
            ..Default::default()
        })));
        let state = DesktopState::from_settings_path_with_mutable_key(
            settings_path,
            std::sync::Arc::clone(&key_slot),
        );
        let app = mock_app_handle();

        state.run_boot_probe(app.clone()).await;
        let status = api_key_status(&state);
        assert!(!status.connected);
        assert_eq!(status.source, "keyring_error");
        assert!(
            status
                .last_error
                .as_deref()
                .is_some_and(|m| m.contains("simulated vault failure")),
            "expected keyring error in status.last_error, got {:?}",
            status.last_error
        );
        let events = state.events_after(0);
        assert!(events.iter().any(|e| matches!(
            &e.payload,
            FrontendEvent::Toast(t) if t.severity == skarn_protocol::ToastSeverity::Warning
        )));

        struct EnvGuard {
            skarn: Option<std::ffi::OsString>,
            selora: Option<std::ffi::OsString>, // skarn-v1-migration-compat
        }
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.skarn {
                    Some(v) => std::env::set_var("SKARN_API_KEY", v),
                    None => std::env::remove_var("SKARN_API_KEY"),
                }
                let prev_legacy = &self.selora; // skarn-v1-migration-compat
                match prev_legacy {
                    Some(v) => std::env::set_var("SELORA_API_KEY", v), // skarn-v1-migration-compat
                    None => std::env::remove_var("SELORA_API_KEY"),    // skarn-v1-migration-compat
                }
            }
        }
        let _env_lock = skarn_runtime::API_KEY_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _env_restore = EnvGuard {
            skarn: std::env::var_os("SKARN_API_KEY"),
            selora: std::env::var_os("SELORA_API_KEY"), // skarn-v1-migration-compat
        };
        std::env::remove_var("SKARN_API_KEY");
        std::env::remove_var("SELORA_API_KEY"); // skarn-v1-migration-compat

        assert_eq!(
            skarn_settings::env_var_with_legacy_source("SKARN_API_KEY", "SELORA_API_KEY"), // skarn-v1-migration-compat
            None
        );
        std::env::set_var("SELORA_API_KEY", "sk-legacy-env"); // skarn-v1-migration-compat
        assert_eq!(
            skarn_settings::env_var_with_legacy_source("SKARN_API_KEY", "SELORA_API_KEY"), // skarn-v1-migration-compat
            Some(("sk-legacy-env".into(), "SELORA_API_KEY")) // skarn-v1-migration-compat
        );
        std::env::set_var("SKARN_API_KEY", "sk-primary-env");
        assert_eq!(
            skarn_settings::env_var_with_legacy_source("SKARN_API_KEY", "SELORA_API_KEY"), // skarn-v1-migration-compat
            Some(("sk-primary-env".into(), "SKARN_API_KEY"))
        );
    }
}
