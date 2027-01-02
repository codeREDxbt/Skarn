use skarn_protocol::{
    CoreInstanceId, FrontendEvent, ProtocolErrorDto, RecentProjectDto, SessionId, ToastDto,
    ToastSeverity,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use uuid::Uuid;

use crate::agents_preferences::AgentPreferencesState;
use crate::events::RuntimeEvent;
use crate::lsp_bridge::LspBridge;
use crate::sessions::{ApiKeySource, EngineConfig, SessionEngine};
use crate::workspace::Workspace;

use super::event_log::EventLog;
#[cfg(any(test, feature = "test-support"))]
use super::hot_exit_state::test_hot_exit_dir;
use super::hot_exit_state::HotExitWriter;
use super::layout_lifecycle::LayoutStore;
use super::settings_helpers::{lsp_server_paths, settings_view_with_decisions};
use super::workflow_stream::{production_workflow_host, WorkflowHostFactory};
use super::{AppSurface, HostPlatformServices, NoopHostPlatformServices, SkarnRuntime};

impl Drop for SkarnRuntime {
    fn drop(&mut self) {
        // A worker may still hold an upgraded weak log when the runtime goes away.
        self.log.close();
    }
}

impl SkarnRuntime {
    /// The production constructor: `%APPDATA%\skarn\settings.json` (or
    /// the `SKARN_SETTINGS_DIR` / legacy override).
    pub fn new() -> Self {
        let new_path = skarn_settings::Settings::default_path();
        let old_path = skarn_settings::legacy_settings_dir_if_active()
            .map(|dir| dir.join(skarn_settings::SETTINGS_FILE_NAME));
        let state = Self::from_settings_path_with_fallback(new_path, old_path);
        // Attach a workspace at boot ONLY when `SKARN_WORKSPACE_ROOT` (with
        // legacy fallback) is explicitly provided. Never fall back to the
        // executable folder or current working directory — stay in explicit
        // Scratch (No Project) mode instead.
        let boot_root = skarn_settings::env_var_with_legacy_fallback(
            "SKARN_WORKSPACE_ROOT",
            "SELORA_WORKSPACE_ROOT", // skarn-v1-migration-compat
        )
        .map(|root| PathBuf::from(root.trim()))
        .filter(|root| !root.as_os_str().is_empty() && root.is_dir());
        if let Some(root) = boot_root {
            if state.attach_workspace(root).is_ok() {
                // Recover unsaved edits before the window asks for its first
                // bootstrap. There is no `AppHandle` yet, so warnings are
                // recorded (replayed with the boot events) and the restored
                // buffers ride the bootstrap.
                let report = state.hot_exit_restore_workspace();
                for warning in report.warnings {
                    state.log.push(
                        FrontendEvent::Toast(ToastDto {
                            severity: ToastSeverity::Warning,
                            message: warning,
                        }),
                        None,
                        None,
                    );
                }
            }
        }
        state
    }

    /// Hermetic constructor: an explicit settings path. The Ã‚Â§4.4 boot toast
    /// (a settings load/wipe error) is recorded *during construction* Ã¢â‚¬â€ no
    /// `AppHandle` exists yet, so it is recorded, not emitted; the replay
    /// flow (Ã‚Â§3.4) delivers it, and its sequence is Ã¢â€°Â¤ the bootstrap's
    /// `snapshot_sequence`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_settings_path(settings_path: PathBuf) -> Self {
        Self::from_settings_path_with_key(
            settings_path,
            None,
            ApiKeySource::Mutable(Arc::new(Mutex::new(Ok(None)))),
        )
    }

    pub fn from_settings_path_with_fallback(
        settings_path: PathBuf,
        legacy_settings_path: Option<PathBuf>,
    ) -> Self {
        Self::from_settings_path_with_key(
            settings_path,
            legacy_settings_path,
            ApiKeySource::Keyring,
        )
    }

    /// Hermetic constructor backed by [`ApiKeySource::NoKeyring`] so headless
    /// integration tests (e.g. external CLI / ACP planes on Linux CI) never
    /// depend on a desktop secret service / D-Bus keyring.
    #[doc(hidden)]
    pub fn from_settings_path_without_keyring(settings_path: PathBuf) -> Self {
        Self::from_settings_path_with_key(settings_path, None, ApiKeySource::NoKeyring)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_settings_path_with_mutable_key(
        settings_path: PathBuf,
        key: Arc<Mutex<Result<Option<String>, ProtocolErrorDto>>>,
    ) -> Self {
        Self::from_settings_path_with_key(settings_path, None, ApiKeySource::Mutable(key))
    }

    fn from_settings_path_with_key(
        settings_path: PathBuf,
        legacy_settings_path: Option<PathBuf>,
        key_source: ApiKeySource,
    ) -> Self {
        let layout_store = Arc::new(LayoutStore::new(settings_path.clone()));
        // Hot-exit snapshots live beside `settings.json` in the app-data
        // root (`<app-data>/hot-exit`); the settings path is the one place
        // that already resolves `SKARN_SETTINGS_DIR` and `%APPDATA%`.
        let parent_dir = settings_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(std::path::Path::to_path_buf);
        let hot_exit_dir = parent_dir.clone().unwrap_or_else(|| PathBuf::from("."));
        let preferences_path = parent_dir.map(|dir| dir.join("agent-preferences.json"));
        // Same semantics as `Settings::load_or_default`: fall back to the
        // defaults and keep the error for the caller to toast.
        let (mut settings, load_error) = match skarn_settings::load_from_with_legacy_fallback(
            &settings_path,
            legacy_settings_path.as_deref(),
        ) {
            Ok(settings) => (settings, None),
            Err(error) => (skarn_settings::Settings::default(), Some(error)),
        };
        let reconcile_warning = match preferences_path.as_deref() {
            Some(prefs_path) => crate::agents_preferences::reconcile_startup_at(
                &settings_path,
                &mut settings,
                prefs_path,
            )
            .err(),
            None => None,
        };
        let state = Self::from_parts(
            settings,
            layout_store,
            key_source,
            hot_exit_dir,
            preferences_path,
            true,
        );
        if let Some(error) = load_error {
            state.log.push(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Error,
                    message: format!("Settings could not be loaded: {error}"),
                }),
                None,
                None,
            );
        } else if let Some(warning) = reconcile_warning {
            state.log.push(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Warning,
                    message: format!(
                        "Agent preferences could not be reconciled at startup: {warning}"
                    ),
                }),
                None,
                None,
            );
        }
        state
    }

    /// The no-IO constructor for the state tests: settings provided directly,
    /// store at the default path. No test that uses it ever persists, so the
    /// default path is never written; the round-trip tests use
    /// [`SkarnRuntime::from_settings_path`] with a tempdir instead. The
    /// session engine gets a fixed test key (and the gateway follows
    /// `settings.skarn.base_url`, so a loopback mock gateway is just a
    /// settings field) Ã¢â‚¬â€ no test ever touches the real Credential Manager.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_settings(settings: skarn_settings::Settings) -> Self {
        Self::from_parts(
            settings,
            Arc::new(LayoutStore::new(skarn_settings::Settings::default_path())),
            ApiKeySource::Fixed(Some("sk-gw-desktop-test-key".into())),
            test_hot_exit_dir(),
            None,
            false,
        )
    }

    /// The absent-key twin (the first-run `not_connected` path).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_settings_no_key(settings: skarn_settings::Settings) -> Self {
        Self::from_parts(
            settings,
            Arc::new(LayoutStore::new(skarn_settings::Settings::default_path())),
            ApiKeySource::Fixed(None),
            test_hot_exit_dir(),
            None,
            false,
        )
    }

    fn from_parts(
        settings: skarn_settings::Settings,
        layout_store: Arc<LayoutStore>,
        key_source: ApiKeySource,
        hot_exit_dir: PathBuf,
        preferences_path: Option<PathBuf>,
        persist_settings: bool,
    ) -> Self {
        let core_instance_id =
            CoreInstanceId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
        let lsp_paths = lsp_server_paths(&settings);
        let log = Arc::new(EventLog::new(core_instance_id));
        let workspace: Arc<Mutex<Option<Workspace>>> = Arc::new(Mutex::new(None));
        let workspace_root: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
        let lsp: Arc<Mutex<Option<LspBridge>>> = Arc::new(Mutex::new(None));
        let lsp_epoch = Arc::new(AtomicU64::new(0));
        let is_test_override = key_source.is_test_override();
        let sessions = Arc::new(SessionEngine::new(EngineConfig {
            base_url: settings.skarn.base_url.clone(),
            active_model: settings.skarn.active_model.clone(),
            agent: (*settings.agent).clone(),
            key_source,
        }));
        sessions.set_decision_settings(settings.decision_providers.clone());
        sessions.set_provider_models(settings.skarn.provider_models.clone());
        let laya_root = if is_test_override {
            hot_exit_dir.join("laya")
        } else {
            skarn_decision::resolve_laya_root().unwrap_or_else(|_| hot_exit_dir.join("laya"))
        };
        let laya_manager = Arc::new(skarn_decision::LayaLifecycleManager::new(laya_root));
        let laya_last_self_test = Arc::new(Mutex::new(None));
        let trust = sessions.live_trust();

        // Hook post-mutation buffer refresh & LSP reload from SessionEngine / Undo / Reapply.
        let refresh_workspace = Arc::clone(&workspace);
        let refresh_root = Arc::clone(&workspace_root);
        let refresh_lsp = Arc::clone(&lsp);
        let refresh_lsp_paths = lsp_paths.clone();
        let refresh_lsp_epoch = Arc::clone(&lsp_epoch);
        let refresh_trust = Arc::clone(&trust);
        let refresh_log = Arc::clone(&log);
        let refresh_hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let Some(expected_root) = refresh_root
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone()
            else {
                return;
            };
            let outcome = {
                let guard = refresh_workspace
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                let Some(open) = guard.as_ref() else {
                    return;
                };
                if open.root() != expected_root.as_path() {
                    return;
                }
                open.refresh_clean_buffers()
            };
            let started_epoch = refresh_lsp_epoch.load(Ordering::SeqCst);
            for snapshot in outcome.updated {
                let abs = expected_root.join(snapshot.path.as_str());
                let emit_log = Arc::clone(&refresh_log);
                let emit_epoch = Arc::clone(&refresh_lsp_epoch);
                let emit: crate::lsp_bridge::Emit = Arc::new(move |event| {
                    if emit_epoch.load(Ordering::SeqCst) == started_epoch {
                        emit_log.push(event, None, None);
                    }
                });
                let mut guard = refresh_lsp
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if refresh_lsp_epoch.load(Ordering::SeqCst) == started_epoch {
                    if guard.is_none() && refresh_trust.is_trusted() {
                        *guard = Some(LspBridge::start_with_paths(
                            expected_root.clone(),
                            emit,
                            refresh_lsp_paths.clone(),
                        ));
                    }
                    if let Some(bridge) = guard.as_ref() {
                        bridge.reload(abs, snapshot.text.clone());
                    }
                }
                drop(guard);
                refresh_log.push(FrontendEvent::BufferSnapshot(snapshot), None, None);
            }
            for cleared in outcome.cleared {
                refresh_log.push(FrontendEvent::BufferConflictCleared(cleared), None, None);
            }
            for skipped in &outcome.skipped {
                let abs = expected_root.join(skipped.path.as_str());
                let guard = refresh_lsp
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if let Some(bridge) = guard.as_ref() {
                    bridge.invalidate_diagnostics(&abs);
                }
            }
            for conflict in outcome.conflicts {
                refresh_log.push(FrontendEvent::BufferConflict(conflict), None, None);
            }
        });

        let grant_store = Arc::clone(&layout_store);
        let grant_log = Arc::clone(&log);
        let settings_save_warned = Arc::new(AtomicBool::new(false));
        let grant_warned = Arc::clone(&settings_save_warned);
        let sync_grants_hook: crate::sessions::SyncGrantsHook = Arc::new(move |entries| {
            let persisted: Vec<skarn_decision::ScopedGrantEntry> = entries
                .iter()
                .filter(|entry| {
                    matches!(
                        entry.decision,
                        skarn_decision::GrantDecision::AllowProject
                            | skarn_decision::GrantDecision::DenyProject
                    ) && !(entry.decision == skarn_decision::GrantDecision::AllowProject
                        && entry.max_risk >= skarn_decision::RiskLevel::High)
                })
                .cloned()
                .collect();
            match grant_store.load_settings() {
                Ok(mut current) => {
                    current.agent.scoped_grants = persisted;
                    if let Err(err) = grant_store.save_settings(&current) {
                        record_settings_save_warning_to(Some(&grant_log), &grant_warned, &err);
                    } else {
                        grant_warned.store(false, Ordering::SeqCst);
                    }
                }
                Err(err) => {
                    crate::crash_log::record_warning(
                        "settings_load_for_grants",
                        &format!("Failed to load settings before saving grants: {err}"),
                    );
                }
            }
        });

        sessions.configure_desktop(
            Arc::clone(&trust),
            Arc::clone(&workspace),
            hot_exit_dir.clone(),
            refresh_hook,
            sync_grants_hook,
        );
        sessions
            .planes()
            .apply_binary_overrides(&settings.plane_binaries);
        let plane_updater = Arc::new(crate::plane_updater::PlaneUpdater::new());
        plane_updater.set_user_binary_overrides(&settings.plane_binaries);
        plane_updater.set_app_data_dir(hot_exit_dir.clone());
        plane_updater.bind_event_log(Arc::clone(&log));
        sessions
            .planes()
            .set_discovery_cache(plane_updater.discovery_cache());
        let plane_installer = Arc::new(crate::plane_installer::PlaneInstaller::new());
        let plane_login = Arc::new(crate::plane_installer::PlaneLoginGuard::new());

        let hot_exit_writer = HotExitWriter::new(Arc::downgrade(&log));
        Self {
            log,
            settings: Arc::new(Mutex::new(settings_view_with_decisions(
                &settings,
                &trust,
                Some(sessions.as_ref()),
                Some(laya_manager.as_ref()),
                None,
                Some(hot_exit_dir.as_path()),
            ))),
            // Â§4: the bootstrap reflects the persisted layout; Â§4.3's
            // sanitization runs on load.
            layout: Arc::new(Mutex::new(LayoutStore::load_layout(&settings))),
            layout_store,
            sessions,
            trust,
            workspace,
            workspace_root,
            search_epoch: Arc::new(AtomicU64::new(0)),
            active_buffer: Arc::new(Mutex::new(None)),
            lsp,
            lsp_paths,
            lsp_epoch,
            workflow_runs: Arc::new(Mutex::new(HashMap::new())),
            workflow_hosts: Arc::new(Mutex::new(
                Arc::new(production_workflow_host) as WorkflowHostFactory
            )),
            terminals: crate::terminal::TerminalManager::new(),
            hot_exit_dir: Arc::new(Mutex::new(hot_exit_dir)),
            hot_exit_writer,
            hot_exit_digests: Arc::new(Mutex::new(HashMap::new())),
            preferences_path,
            laya_manager,
            laya_last_self_test,
            recent_projects: Arc::new(Mutex::new(
                settings
                    .recent_projects
                    .iter()
                    .map(|p| RecentProjectDto {
                        path: skarn_fs::strip_verbatim_prefix(&p.path).into_owned(),
                        name: p.name.clone(),
                        last_opened_at: p.last_opened_at,
                    })
                    .collect(),
            )),
            startup_mode: Arc::new(Mutex::new(settings.startup_mode)),
            last_active_surface: Arc::new(Mutex::new(skarn_protocol::normalize_surface_name(
                &settings.last_active_surface,
            ))),
            keep_running_in_tray: Arc::new(Mutex::new(settings.keep_running_in_tray)),
            settings_io_lock: Arc::new(Mutex::new(())),
            settings_save_warned,
            persist_settings,
            host_services: Arc::new(std::sync::RwLock::new(Arc::new(NoopHostPlatformServices))),
            agent_preferences: Arc::new(AgentPreferencesState::default()),
            plane_updater,
            plane_installer,
            plane_login,
        }
    }

    /// Subscribe to shell-agnostic runtime events (turn deltas, turn done,
    /// model handoffs, agent state changes, approvals, session updates,
    /// sequenced protocol envelopes, and agent preferences updates).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<RuntimeEvent> {
        self.log.subscribe()
    }

    /// Register shell-provided platform services (Tauri, GPUI, etc.).
    pub fn set_host_services(&self, services: Arc<dyn HostPlatformServices>) {
        if let Ok(mut guard) = self.host_services.write() {
            *guard = services;
        }
    }

    pub fn host_services(&self) -> Arc<dyn HostPlatformServices> {
        self.host_services
            .read()
            .map(|guard| Arc::clone(&*guard))
            .unwrap_or_else(|_| Arc::new(NoopHostPlatformServices))
    }

    pub fn agent_preferences(&self) -> &Arc<AgentPreferencesState> {
        &self.agent_preferences
    }

    pub fn preferences_path(&self) -> Option<&PathBuf> {
        self.preferences_path.as_ref()
    }

    pub fn startup_mode(&self) -> skarn_protocol::StartupMode {
        *self
            .startup_mode
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn last_active_surface(&self) -> String {
        self.last_active_surface
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn keep_running_in_tray(&self) -> bool {
        *self
            .keep_running_in_tray
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn record_settings_save_warning(&self, error: &impl std::fmt::Display) {
        record_settings_save_warning_to(Some(&self.log), &self.settings_save_warned, error);
    }

    pub(super) fn clear_settings_save_warning(&self) {
        self.settings_save_warned.store(false, Ordering::SeqCst);
    }

    pub(super) fn update_persisted_settings<F>(&self, mutate: F) -> Result<(), ProtocolErrorDto>
    where
        F: FnOnce(&mut skarn_settings::Settings) -> Result<(), ProtocolErrorDto>,
    {
        if !self.persist_settings {
            return Ok(());
        }
        let _io = self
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
        mutate(&mut settings)?;
        match self.layout_store.save_settings(&settings) {
            Ok(()) => {
                self.clear_settings_save_warning();
                Ok(())
            }
            Err(error) => {
                self.record_settings_save_warning(&error);
                Err(ProtocolErrorDto {
                    code: "settings_save_failed".into(),
                    message: format!("Failed to save settings: {error}"),
                    retryable: true,
                    ..Default::default()
                })
            }
        }
    }

    /// Update `last_active_surface` in memory immediately and persist to `settings.json`
    /// off the event-loop thread when `persist_settings` is enabled.
    #[allow(clippy::too_many_arguments)]
    pub fn save_pending_image_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
        mime_type: &str,
        data_base64: &str,
        name: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<(), String> {
        self.sessions.save_pending_image_attachment(
            session_id,
            attachment_id,
            mime_type,
            data_base64,
            name,
            width,
            height,
        )
    }

    pub fn remove_pending_image_attachment(&self, session_id: &str, attachment_id: &str) {
        self.sessions
            .remove_pending_image_attachment(session_id, attachment_id);
    }

    pub fn record_surface_focus(&self, surface: AppSurface) {
        let target = surface.as_str().to_owned();
        {
            let mut guard = self
                .last_active_surface
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *guard == target {
                return;
            }
            *guard = target;
        }
        if !self.persist_settings {
            return;
        }
        let store = Arc::clone(&self.layout_store);
        let io_lock = Arc::clone(&self.settings_io_lock);
        let latest = Arc::clone(&self.last_active_surface);
        // Only retain the log while recording a warning.
        let focus_log = Arc::downgrade(&self.log);
        let focus_warned = Arc::clone(&self.settings_save_warned);
        crate::async_rt::spawn_blocking(move || {
            let _io = io_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let desired = latest
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            match store.load_settings() {
                Ok(mut settings) => {
                    if settings.last_active_surface != desired {
                        settings.last_active_surface = desired;
                        if let Err(err) = store.save_settings(&settings) {
                            let upgraded = focus_log.upgrade();
                            record_settings_save_warning_to(
                                upgraded.as_deref(),
                                &focus_warned,
                                &err,
                            );
                        } else {
                            focus_warned.store(false, Ordering::SeqCst);
                        }
                    }
                }
                Err(err) => {
                    crate::crash_log::record_warning(
                        "settings_load_for_focus",
                        &format!("Failed to load settings before saving surface focus: {err}"),
                    );
                }
            }
        });
    }

    /// Synchronously update and persist `last_active_surface`, returning `true` if changed.
    pub(super) fn set_last_active_surface_sync(
        &self,
        surface: AppSurface,
    ) -> Result<bool, ProtocolErrorDto> {
        let target = surface.as_str().to_owned();
        {
            let mut guard = self
                .last_active_surface
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *guard == target {
                return Ok(false);
            }
            *guard = target.clone();
        }
        self.update_persisted_settings(|settings| {
            settings.last_active_surface = target;
            Ok(())
        })?;
        Ok(true)
    }

    pub fn switch_session_for_window(
        &self,
        session_id: &SessionId,
    ) -> Result<(), ProtocolErrorDto> {
        self.sessions.switch_session(session_id)?;
        self.publish_chat_bootstrap(None);
        Ok(())
    }
}

/// Emit a single deduplicated warning toast and rotating log record when
/// persisting `settings.json` fails. Cleared on the next successful save.
fn record_settings_save_warning_to(
    log: Option<&EventLog>,
    warned: &AtomicBool,
    error: &impl std::fmt::Display,
) {
    crate::crash_log::record_warning("settings_save", &error.to_string());
    if let Some(log) = log {
        if !warned.swap(true, Ordering::SeqCst) {
            log.push(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Warning,
                    message: format!("Failed to save settings: {error}"),
                }),
                None,
                None,
            );
        }
    }
}
