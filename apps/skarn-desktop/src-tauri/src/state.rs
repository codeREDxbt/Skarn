//! Thin Tauri shell state adapter wrapping `Arc<SkarnRuntime>`.

#[cfg(test)]
use skarn_protocol::CoreInstanceId;
use skarn_protocol::{
    AgentsSnapshotDto, ApiKeyStatusDto, BootstrapState, BufferSnapshotDto, CommandResultDto,
    ConnectResultDto, EventEnvelope, FrontendCommand, FrontendEvent, ModelDto, ProtocolErrorDto,
    RequestEnvelope, RequestId, SessionId, SettingsPatchDto, StartupMode,
};
use skarn_runtime::{AppSurface, EventLog, HostPlatformServices, RuntimeEvent, SkarnRuntime};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::Emitter;

pub use skarn_runtime::{CloseChoice, CloseOutcome};

/// Tauri implementation of [`HostPlatformServices`] so `skarn-runtime` can
/// invoke OS/window capabilities without importing any `tauri` crate.
struct TauriHostPlatformServices<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> TauriHostPlatformServices<R> {
    fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> HostPlatformServices for TauriHostPlatformServices<R> {
    fn open_external_url(&self, url: &str) -> Result<(), ProtocolErrorDto> {
        tauri_plugin_opener::open_url(url, None::<&str>).map_err(|error| ProtocolErrorDto {
            code: "external_open_failed".into(),
            message: format!("Could not open the link: {error}"),
            retryable: true,
            ..Default::default()
        })
    }

    fn sync_tray_icon(&self, enabled: bool) -> Result<(), ProtocolErrorDto> {
        crate::window_lifecycle::sync_tray_icon(&self.app, enabled)
    }

    fn ensure_editor_window(&self) -> Result<(), ProtocolErrorDto> {
        crate::window_lifecycle::ensure_editor_window(&self.app).map(|_| ())
    }

    fn pick_folder(&self) -> Result<Option<PathBuf>, ProtocolErrorDto> {
        Ok(rfd::FileDialog::new()
            .set_title("Open Folder in Skarn")
            .pick_folder())
    }
}

/// Forward a [`RuntimeEvent`] onto Tauri's existing IPC channels (`skarn://event`,
/// `skarn://agent-preferences`) with identical DTO payloads.
pub(crate) fn forward_runtime_event<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    event: RuntimeEvent,
) {
    match event {
        RuntimeEvent::AgentPreferencesUpdated(prefs) => {
            let _ = app.emit("skarn://agent-preferences", &prefs);
        }
        other => {
            if let Some(envelope) = other.envelope() {
                let _ = app.emit("skarn://event", envelope);
            }
        }
    }
}

/// Spawn the lightweight background task bridging `SkarnRuntime::subscribe()`
/// onto Tauri's IPC event channels.
pub(crate) fn spawn_runtime_event_forwarder<R: tauri::Runtime>(
    desktop: &DesktopState,
    app: &tauri::AppHandle<R>,
) {
    let mut rx = desktop.subscribe();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(event) => forward_runtime_event(&handle, event),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

#[derive(Clone)]
pub struct DesktopState {
    runtime: Arc<SkarnRuntime>,
}

#[allow(dead_code)]
pub type AppState = DesktopState;

impl Default for DesktopState {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopState {
    pub fn new() -> Self {
        Self {
            runtime: Arc::new(SkarnRuntime::new()),
        }
    }

    pub fn runtime(&self) -> &Arc<SkarnRuntime> {
        &self.runtime
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<RuntimeEvent> {
        self.runtime.subscribe()
    }

    pub fn bind_app<R: tauri::Runtime>(&self, app: &tauri::AppHandle<R>) {
        self.runtime
            .set_host_services(Arc::new(TauriHostPlatformServices::new(app.clone())));
    }

    #[cfg(test)]
    pub fn from_settings_path(settings_path: PathBuf) -> Self {
        Self {
            runtime: Arc::new(SkarnRuntime::from_settings_path(settings_path)),
        }
    }

    #[cfg(test)]
    pub fn from_settings_path_with_mutable_key(
        settings_path: PathBuf,
        key: std::sync::Arc<std::sync::Mutex<Result<Option<String>, ProtocolErrorDto>>>,
    ) -> Self {
        Self {
            runtime: Arc::new(SkarnRuntime::from_settings_path_with_mutable_key(
                settings_path,
                key,
            )),
        }
    }

    #[cfg(test)]
    pub fn with_settings(settings: skarn_settings::Settings) -> Self {
        Self {
            runtime: Arc::new(SkarnRuntime::with_settings(settings)),
        }
    }

    #[cfg(test)]
    pub fn with_settings_no_key(settings: skarn_settings::Settings) -> Self {
        Self {
            runtime: Arc::new(SkarnRuntime::with_settings_no_key(settings)),
        }
    }

    #[cfg(test)]
    pub fn sessions(&self) -> Arc<skarn_runtime::sessions::SessionEngine> {
        self.runtime.sessions()
    }

    #[allow(dead_code)]
    pub fn event_log(&self) -> Arc<EventLog> {
        self.runtime.event_log()
    }

    #[cfg(test)]
    pub fn core_instance_id(&self) -> CoreInstanceId {
        self.runtime.core_instance_id()
    }

    pub fn startup_mode(&self) -> StartupMode {
        self.runtime.startup_mode()
    }

    pub fn last_active_surface(&self) -> String {
        self.runtime.last_active_surface()
    }

    pub fn keep_running_in_tray(&self) -> bool {
        self.runtime.keep_running_in_tray()
    }

    pub fn bootstrap(&self) -> BootstrapState {
        self.runtime.bootstrap()
    }

    pub fn agents_snapshot(&self) -> AgentsSnapshotDto {
        self.runtime.agents_snapshot()
    }

    pub fn events_after(&self, sequence: u64) -> Vec<EventEnvelope<FrontendEvent>> {
        self.runtime.events_after(sequence)
    }

    pub fn persist_layout(&self) -> Result<(), String> {
        self.runtime.persist_layout().map_err(|e| e.to_string())
    }

    pub fn shutdown_terminals(&self) {
        self.runtime.shutdown_terminals();
    }

    pub fn hot_exit_prune_stale(&self) {
        self.runtime.hot_exit_prune_stale()
    }

    pub fn hot_exit_capture(&self) {
        self.runtime.hot_exit_capture()
    }

    pub fn handle_close_request<F>(&self, prompt: F) -> CloseOutcome
    where
        F: FnOnce(&[BufferSnapshotDto]) -> CloseChoice,
    {
        self.runtime.handle_close_request(prompt)
    }

    pub fn record_surface_focus<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        surface: AppSurface,
    ) {
        self.bind_app(app);
        self.runtime.record_surface_focus(surface);
    }

    pub(crate) fn switch_session_for_window<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        session_id: &SessionId,
    ) -> Result<(), ProtocolErrorDto> {
        self.bind_app(app);
        self.runtime.switch_session_for_window(session_id)
    }

    #[cfg(test)]
    pub(crate) fn set_active_model<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        model_id: &str,
    ) -> Result<String, ProtocolErrorDto> {
        self.bind_app(app);
        self.runtime.set_active_model(model_id)
    }

    pub(crate) async fn run_boot_probe<R: tauri::Runtime>(&self, app: tauri::AppHandle<R>) {
        self.bind_app(&app);
        self.runtime.run_boot_probe().await;
    }

    pub fn apply_settings_update<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        patch: SettingsPatchDto,
        request_id: Option<RequestId>,
    ) -> Result<BootstrapState, ProtocolErrorDto> {
        self.bind_app(app);
        self.runtime.apply_settings_update(patch, request_id)
    }

    pub fn dispatch_result<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        envelope: RequestEnvelope<FrontendCommand>,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        self.bind_app(app);
        self.runtime.dispatch_result(envelope)
    }

    #[cfg(test)]
    pub fn dispatch<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        envelope: RequestEnvelope<FrontendCommand>,
    ) -> Result<BootstrapState, ProtocolErrorDto> {
        self.bind_app(app);
        self.runtime.dispatch(envelope)
    }

    pub fn explorer_with_workspace<T>(
        &self,
        id: &str,
        action: impl FnOnce(&skarn_runtime::workspace::Workspace) -> Result<T, String>,
    ) -> Result<T, String> {
        self.runtime.explorer_with_workspace(id, action)
    }

    pub fn explorer_publish<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        workspace_id: &str,
        closed: Vec<BufferSnapshotDto>,
    ) {
        self.bind_app(app);
        self.runtime.explorer_publish(workspace_id, closed);
    }

    pub async fn connect_api_key<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        api_key: String,
        base_url: Option<String>,
        use_stored_key: bool,
    ) -> Result<ConnectResultDto, ProtocolErrorDto> {
        self.bind_app(app);
        self.runtime
            .connect_api_key(api_key, base_url, use_stored_key)
            .await
    }

    pub async fn fetch_models<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
    ) -> Result<Vec<ModelDto>, ProtocolErrorDto> {
        self.bind_app(app);
        self.runtime.fetch_models().await
    }

    pub fn disconnect_api_key<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
    ) -> Result<(), ProtocolErrorDto> {
        self.bind_app(app);
        self.runtime.disconnect_api_key()
    }

    pub fn api_key_status(&self) -> ApiKeyStatusDto {
        self.runtime.api_key_status()
    }
}

#[allow(dead_code)]
fn _assert_send_sync<T: Send + Sync>() {}

#[cfg(test)]
mod tests {
    use super::*;
    use skarn_protocol::{WorkspaceId, PROTOCOL_VERSION};
    use tauri::Manager;

    fn mock_app_handle() -> tauri::AppHandle<tauri::test::MockRuntime> {
        tauri::test::mock_app().handle().clone()
    }

    fn envelope(
        state: &DesktopState,
        command: FrontendCommand,
    ) -> RequestEnvelope<FrontendCommand> {
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(WorkspaceId::new("no-workspace").expect("valid id")),
            core_instance_id: Some(state.core_instance_id()),
            request_id: RequestId::new("request-1").expect("valid id"),
            session_id: None,
            payload: command,
        }
    }

    #[test]
    fn open_editor_window_switches_workspace_opens_file_and_updates_surface() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let project_dir = dir.path().join("repo");
        std::fs::create_dir_all(project_dir.join("src")).expect("mkdir src");
        std::fs::write(project_dir.join("src/lib.rs"), "pub fn ready() {}\n").expect("write");

        let state = DesktopState::from_settings_path(settings_path.clone());
        let app = mock_app_handle();
        state.record_surface_focus(&app, AppSurface::Agents);
        assert_eq!(state.bootstrap().last_active_surface, "agents");

        let boot = state
            .dispatch(
                &app,
                envelope(
                    &state,
                    FrontendCommand::OpenEditorWindow {
                        project_path: Some(project_dir.to_string_lossy().into_owned()),
                        file_path: Some("src/lib.rs".into()),
                    },
                ),
            )
            .expect("OpenEditorWindow succeeds");

        assert_eq!(boot.last_active_surface, "editor");
        assert!(boot.workspace.root.is_some());
        assert_eq!(boot.buffers.len(), 1);
        assert_eq!(boot.buffers[0].path.as_str(), "src/lib.rs");
        assert_eq!(
            boot.active_buffer_id.as_ref(),
            Some(&boot.buffers[0].buffer_id)
        );
        assert!(app
            .get_webview_window(crate::window_lifecycle::EDITOR_LABEL)
            .is_some());
        let persisted = skarn_settings::Settings::load_from(&settings_path).expect("load settings");
        assert_eq!(persisted.last_active_surface, "editor");
    }
}
