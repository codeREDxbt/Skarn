use super::*;

impl RuntimeBridge {
    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        self.sidebar_auto_collapsed_by_inspector = false;
        cx.notify();
    }

    pub fn set_view_mode(&mut self, mode: TranscriptViewMode, cx: &mut Context<Self>) {
        self.view_mode = mode;
        cx.notify();
    }

    pub fn cycle_view_mode(&mut self, cx: &mut Context<Self>) {
        self.view_mode = self.view_mode.next();
        cx.notify();
    }

    pub(super) fn save_gpui_preferences(&mut self) {
        if let Some(path) = &self.gpui_prefs_path {
            let prefs = GpuiPreferences {
                default_view_mode: self.default_view_mode.key().to_string(),
                startup_surface: self.startup_surface.key().to_string(),
                editor_right_dock_open: self.editor_right_dock_open,
                sound_cues_enabled: self.sound_cues_enabled,
                rich_composer: self.rich_composer_enabled,
                auto_open_task_list: self.auto_open_task_list,
                inspector_width_px: self.inspector_width_px,
                check_updates_on_startup: self.check_updates_on_startup,
                recent_workspaces: self
                    .recent_workspaces
                    .iter()
                    .map(|p| skarn_fs::strip_verbatim_prefix(p).into_owned())
                    .collect(),
                last_workspace: self
                    .last_workspace
                    .as_deref()
                    .map(skarn_fs::strip_verbatim_path),
            };
            if let Err(err) = prefs.save(path) {
                self.last_error = Some(format!("Could not save preferences: {err}"));
            }
        }
    }

    pub fn set_default_view_mode(&mut self, mode: TranscriptViewMode, cx: &mut Context<Self>) {
        self.default_view_mode = mode;
        self.view_mode = mode;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_startup_surface(&mut self, surface: StartupSurface, cx: &mut Context<Self>) {
        self.startup_surface = surface;
        let mode = surface.to_startup_mode();
        let env = self.envelope(FrontendCommand::SetStartupMode { mode }, None);
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.bootstrap.startup_mode = mode;
            self.bootstrap.settings.startup_mode = mode;
        } else if let Err(err) = res {
            self.record_result(Err(err));
        }
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_theme(&mut self, variant: ThemeVariant, cx: &mut Context<Self>) {
        self.theme_variant = variant;
        let patch = SettingsPatchDto {
            theme: Some(variant.settings_key().to_string()),
            ..Default::default()
        };
        let env = self.envelope(FrontendCommand::SettingsUpdate { patch }, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn set_local_only(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.local_only = enabled;
        if enabled {
            self._update_task = Task::ready(());
            self.update_status = UpdateStatus::BlockedLocalOnly;
        } else if matches!(self.update_status, UpdateStatus::BlockedLocalOnly) {
            self.update_status = if crate::updates::UPDATES_ENABLED {
                UpdateStatus::Idle
            } else {
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into())
            };
        }
        let patch = SettingsPatchDto {
            local_only: Some(enabled),
            ..Default::default()
        };
        let env = self.envelope(FrontendCommand::SettingsUpdate { patch }, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn open_settings(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.settings_tab = tab;
        self.settings_open = true;
        self.provider_feedback = None;
        cx.notify();
    }

    /// Open `Settings → Providers` and expand/focus the given coding plane card.
    pub fn open_settings_for_plane(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) {
        self.settings_tab = SettingsTab::Providers;
        self.settings_focused_plane = Some(plane_id);
        self.settings_open = true;
        self.provider_feedback = None;
        cx.notify();
    }

    pub fn take_settings_focused_plane(&mut self) -> Option<skarn_protocol::PlaneId> {
        self.settings_focused_plane.take()
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings_open = false;
            cx.notify();
        }
    }

    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(cx);
        } else {
            self.open_settings(self.settings_tab, cx);
        }
    }

    pub fn set_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.settings_tab = tab;
        cx.notify();
    }

    pub fn clear_last_error(&mut self, cx: &mut Context<Self>) {
        if self.last_error.take().is_some() {
            cx.notify();
        }
    }

    pub fn clear_provider_feedback(&mut self, cx: &mut Context<Self>) {
        if self.provider_feedback.take().is_some() {
            cx.notify();
        }
    }

    pub fn set_sidebar_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.sidebar_search = query;
        cx.notify();
    }

    pub fn connect_provider(
        &mut self,
        api_key: String,
        base_url: String,
        use_stored_key: bool,
        cx: &mut Context<Self>,
    ) {
        if self.provider_operation.is_some() {
            return;
        }
        self.provider_operation = Some(ProviderOperation::Connect);
        self.provider_feedback = None;
        cx.notify();

        let runtime = Arc::clone(&self.runtime);
        let base_opt = {
            let trimmed = base_url.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };

        self._connect_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let handle = skarn_runtime::async_rt::spawn(async move {
                runtime
                    .connect_api_key(api_key, base_opt, use_stored_key)
                    .await
            });
            let result = match handle.await {
                Ok(inner) => inner,
                Err(join_err) => Err(ProtocolErrorDto {
                    code: "connect_task_failed".into(),
                    message: format!("Connection task failed: {join_err}"),
                    retryable: true,
                    ..Default::default()
                }),
            };
            let _ = this.update(cx, |bridge, cx| {
                bridge.provider_operation = None;
                match result {
                    Ok(res) => {
                        bridge.provider_feedback = Some(Ok(format!(
                            "Connected ({} models discovered).",
                            res.models_count
                        )));
                        bridge.last_error = None;
                    }
                    Err(err) => {
                        bridge.provider_feedback = Some(Err(err.message));
                    }
                }
                bridge.resync_from_runtime();
                bridge.refresh_api_key_status_async(cx);
                cx.notify();
            });
        });
    }

    pub fn disconnect_provider(&mut self, cx: &mut Context<Self>) {
        if self.provider_operation.is_some() {
            return;
        }
        self.provider_operation = Some(ProviderOperation::Disconnect);
        self.provider_feedback = None;
        let runtime = Arc::clone(&self.runtime);
        self._connect_task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { runtime.disconnect_api_key() })
                .await;
            let _ = this.update(cx, |bridge, cx| {
                bridge.provider_operation = None;
                if result.is_ok() {
                    bridge.last_error = None;
                }
                bridge.provider_feedback = Some(
                    result
                        .map(|()| "Provider key removed from keyring.".to_string())
                        .map_err(|err| err.message),
                );
                bridge.resync_from_runtime();
                bridge.refresh_api_key_status_async(cx);
                cx.notify();
            });
        });
        cx.notify();
    }

    pub fn set_provider_enabled_models(
        &mut self,
        provider_id: String,
        model_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let env = self.envelope(
            FrontendCommand::SetProviderEnabledModels {
                provider_id,
                model_ids,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    /// Attempt to set the active workspace permission mode (live + persisted).
    /// Returns `false` if blocked by the workspace trust gate (`Untrusted` or `Scratch`
    /// when selecting `Auto` / `Autopilot`).
    pub fn set_permission_mode(&mut self, mode: AgentModeDto, cx: &mut Context<Self>) -> bool {
        match self.runtime.set_permission_mode(mode) {
            Ok(applied) => {
                self.permission_mode = applied;
                self.last_error = None;
                cx.notify();
                true
            }
            Err(err) => {
                if is_untrusted_error(&err.code, &err.message) {
                    self.trigger_untrusted_recovery(
                        "Trust this workspace to allow file edits and commands",
                        Some(mode),
                    );
                }
                self.push_toast(
                    ToastTone::Warn,
                    "Workspace trust required",
                    Some(err.message),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn is_path_trusted(&self, path: &str) -> bool {
        let clean = skarn_fs::strip_verbatim_prefix(path.trim()).into_owned();
        if clean.is_empty() {
            return false;
        }
        self.runtime.is_workspace_trusted(Path::new(&clean))
    }

    pub fn is_active_workspace_trusted(&self) -> bool {
        let Some(proj) = self.active_project() else {
            return false;
        };
        self.runtime.is_workspace_trusted(Path::new(&proj.root))
    }

    pub fn should_show_trust_banner(&self) -> bool {
        let Some(proj) = self.active_project() else {
            return false;
        };
        if self.runtime.is_workspace_trusted(Path::new(&proj.root)) {
            return false;
        }
        let key = project_key(Some(&proj.root));
        self.trust_banner_dismissed_for.as_deref() != Some(key.as_str())
    }

    pub fn trust_active_workspace(&mut self, cx: &mut Context<Self>) {
        if let Some(proj) = self.active_project() {
            self.trust_workspace_path(&proj.root, cx);
        }
    }

    pub fn trust_workspace_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let clean = skarn_fs::strip_verbatim_prefix(path.trim()).into_owned();
        if clean.is_empty() {
            return;
        }
        match self.runtime.trust_workspace(Path::new(&clean)) {
            Ok(snapshot) => {
                self.bootstrap = snapshot;
                let key = project_key(Some(&clean));
                if self.trust_banner_dismissed_for.as_deref() == Some(key.as_str()) {
                    self.trust_banner_dismissed_for = None;
                }
                self.pending_untrusted_recovery = None;
                self.permission_mode = self.runtime.effective_permission_mode();
                self.last_error = None;
                self.push_toast(ToastTone::Ok, "Workspace trusted", Some(clean), None, cx);
            }
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn revoke_workspace_trust_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let clean = skarn_fs::strip_verbatim_prefix(path.trim()).into_owned();
        if clean.is_empty() {
            return;
        }
        match self.runtime.revoke_workspace_trust(Path::new(&clean)) {
            Ok(snapshot) => {
                self.bootstrap = snapshot;
                self.trust_banner_dismissed_for = None;
                self.permission_mode = self.runtime.effective_permission_mode();
                self.last_error = None;
                self.push_toast(
                    ToastTone::Info,
                    "Workspace trust revoked",
                    Some(clean),
                    None,
                    cx,
                );
            }
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn stay_readonly_for_active_workspace(&mut self, cx: &mut Context<Self>) {
        if let Some(proj) = self.active_project() {
            self.trust_banner_dismissed_for = Some(project_key(Some(&proj.root)));
        }
        let _ = self.runtime.set_permission_mode(AgentModeDto::ReadOnly);
        self.permission_mode = AgentModeDto::ReadOnly;
        cx.notify();
    }
}
