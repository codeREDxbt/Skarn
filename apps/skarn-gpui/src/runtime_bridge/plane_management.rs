use super::*;

impl RuntimeBridge {
    /// Persisted per-plane binary path overrides from `settings.json`.
    pub fn plane_binary_overrides(&self) -> skarn_protocol::PlaneBinaryOverridesDto {
        self.bootstrap.settings.plane_binaries.clone()
    }

    /// Configured custom install root (`None` = Skarn's default `<app_data>/tools`).
    pub fn plane_install_root(&self) -> Option<&str> {
        self.bootstrap.settings.plane_install_root.as_deref()
    }

    /// Resolved default install root (`<app_data>/tools`).
    pub fn default_plane_install_root(&self) -> Option<&str> {
        self.bootstrap
            .settings
            .default_plane_install_root
            .as_deref()
    }

    /// Effective install root label shown in Settings → Providers.
    pub fn effective_plane_install_root(&self) -> Option<String> {
        self.plane_install_root()
            .or_else(|| self.default_plane_install_root())
            .map(str::to_owned)
    }

    /// Persist (or reset to default when `None`/empty) the custom Coding Planes install root.
    pub fn save_plane_install_root(
        &mut self,
        raw_root: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let cleaned = raw_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let patch_val = cleaned.clone().unwrap_or_default();
        let env = self.envelope(
            FrontendCommand::SettingsUpdate {
                patch: SettingsPatchDto {
                    plane_install_root: Some(patch_val),
                    ..Default::default()
                },
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.bootstrap.settings.plane_install_root = cleaned.clone();
            let toast_msg = match cleaned {
                Some(ref dir) => format!("New installs will target {dir}"),
                None => "Reset to Skarn default tools folder".to_owned(),
            };
            self.push_toast(
                ToastTone::Ok,
                "Install location updated",
                Some(toast_msg),
                None,
                cx,
            );
        } else if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not update install location",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Open the native OS directory picker via GPUI `cx.prompt_for_paths` to choose
    /// a custom Coding Planes install directory (e.g. `X:\skarn-tools`).
    pub fn prompt_select_plane_install_root(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select Coding Planes Install Folder".into()),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(path) = paths.into_iter().next() {
                    let clean = skarn_fs::display_path(&path);
                    let _ = this.update(cx, |bridge, cx| {
                        let _ = bridge.save_plane_install_root(Some(clean), cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Whether an explicit one-click install is currently running for `plane_id`.
    pub fn is_plane_installing(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        matches!(
            self.plane_installs.get(plane_id),
            Some(skarn_protocol::PlaneInstallState::Installing { .. })
        )
    }

    /// Whether an explicit one-click uninstall is currently running for `plane_id`.
    pub fn is_plane_uninstalling(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        matches!(
            self.plane_installs.get(plane_id),
            Some(skarn_protocol::PlaneInstallState::Uninstalling { .. })
        )
    }

    /// Whether a live auth/model refresh probe is currently in flight for `plane_id`.
    pub fn is_plane_models_refreshing(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        self.plane_models_refreshing.contains(plane_id)
    }

    /// Currently visible refresh status string for `plane_id`. Active
    /// `"Refreshing…"` and errors/warnings remain visible until resolved or
    /// retried; `"Loaded N model(s)"` success notices show transiently for
    /// [`PLANE_REFRESH_SUCCESS_TTL`] only on fresh sign-in or manual refresh.
    pub fn plane_refresh_status(&self, plane_id: &skarn_protocol::PlaneId) -> Option<&str> {
        self.plane_refresh_status.get(plane_id).map(String::as_str)
    }

    /// Compute the exact safe uninstall target label for the confirmation strip (called on click only).
    pub fn preview_plane_uninstall(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Result<String, String> {
        let resolved_exe = self
            .cached_planes
            .iter()
            .find(|p| &p.id == plane_id && p.available)
            .and_then(|p| p.resolved_path.as_deref())
            .map(PathBuf::from)
            .ok_or_else(|| "Plane binary is not currently installed.".to_owned())?;
        let custom_root = self.plane_install_root().map(PathBuf::from);
        let npm_path = skarn_runtime::cli_process::find_executable(&["npm"], &[]);
        skarn_runtime::plan_plane_uninstall(
            plane_id,
            &resolved_exe,
            custom_root.as_deref(),
            npm_path,
        )
        .map(|target| target.describe())
    }

    /// Dispatch an explicit confirmed CLI uninstall (allowed even in `local_only` mode).
    pub fn uninstall_plane_cli_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let env = self.envelope(
            FrontendCommand::UninstallPlaneCli {
                plane_id: plane_id.clone(),
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.plane_login_pending.remove(&plane_id);
            self.opened_plane_login_urls.remove(&plane_id);
            self.plane_auth_required.remove(&plane_id);
            self.plane_models_refreshing.remove(&plane_id);
            self.plane_refresh_status.remove(&plane_id);
            self.manual_model_refresh_pending.remove(&plane_id);
            self.plane_awaiting_first_auth_notice.remove(&plane_id);
            self.cancel_plane_refresh_notice_timer(&plane_id);
            self.plane_refresh_notice_gen.remove(&plane_id);
        } else if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Uninstall unavailable",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Whether a one-click Terminal login flow was launched and awaits re-detection.
    pub fn is_plane_login_pending(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        self.plane_login_pending.contains(plane_id)
    }

    /// Current inline login flow state for `plane_id` (`Idle` when absent or `None`).
    pub fn plane_login_flow(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> skarn_protocol::PlaneLoginFlowState {
        self.plane_updates
            .get(plane_id)
            .and_then(|u| u.login_flow.clone())
            .unwrap_or_default()
    }

    pub(super) fn prune_opened_login_urls(&mut self) {
        self.opened_plane_login_urls.retain(|pid, _| {
            matches!(
                self.plane_updates
                    .get(pid)
                    .and_then(|u| u.login_flow.as_ref()),
                Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::Verifying { .. })
            )
        });
    }

    /// Sync per-plane OAuth URL dedup state and open newly received `AwaitingCode`
    /// browser URLs once via GPUI's native `cx.open_url` (deferred).
    pub(super) fn sync_plane_login_flows(
        &mut self,
        updates: &BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>,
        cx: &mut Context<Self>,
    ) {
        self.opened_plane_login_urls
            .retain(|pid, _| updates.contains_key(pid));
        for (pid, info) in updates {
            match info.login_flow.as_ref() {
                Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode { auth_url, .. })
                    if !auth_url.trim().is_empty() =>
                {
                    let already_opened = self
                        .opened_plane_login_urls
                        .get(pid)
                        .is_some_and(|prev| prev == auth_url);
                    if !already_opened {
                        let url = auth_url.clone();
                        self.opened_plane_login_urls
                            .insert(pid.clone(), url.clone());
                        if pid.as_str() == skarn_protocol::PlaneId::antigravity_acp().as_str() {
                            self.settings_focused_plane = Some(pid.clone());
                            self.settings_tab = SettingsTab::Providers;
                            self.settings_open = true;
                            #[cfg(test)]
                            self.login_url_open_history.push(url.clone());
                            cx.defer(move |cx| {
                                cx.open_url(&url);
                            });
                        }
                    }
                }
                Some(skarn_protocol::PlaneLoginFlowState::Verifying { .. }) => {
                    // Retain dedup entry until verification settles into Idle or Failed.
                }
                _ => {
                    // Reset dedup when returning to Idle, Starting, Failed, or None.
                    self.opened_plane_login_urls.remove(pid);
                }
            }
        }
    }

    /// Trigger an explicit user-clicked one-click CLI install for `plane_id`.
    pub fn install_plane_cli_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        target_dir: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let env = self.envelope(
            FrontendCommand::InstallPlaneCli {
                plane_id: plane_id.clone(),
                target_dir,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Install unavailable",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Trigger an explicit user-clicked CLI sign-in flow.
    /// Antigravity uses Skarn's inline piped OAuth flow (never switches to Terminal);
    /// other planes keep their existing Terminal handoff.
    pub fn login_plane_cli_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let is_antigravity =
            plane_id.as_str() == skarn_protocol::PlaneId::antigravity_acp().as_str();
        if is_antigravity {
            if matches!(
                self.plane_login_flow(&plane_id),
                skarn_protocol::PlaneLoginFlowState::Starting { .. }
                    | skarn_protocol::PlaneLoginFlowState::Verifying { .. }
            ) {
                return Ok(());
            }
            self.opened_plane_login_urls.remove(&plane_id);
            self.settings_focused_plane = Some(plane_id.clone());
        } else if self.plane_login_pending.contains(&plane_id) {
            self.push_toast(
                ToastTone::Info,
                "Sign-in already open in Terminal",
                Some("Finish signing in, then click Check login.".to_owned()),
                None,
                cx,
            );
            cx.notify();
            return Ok(());
        }
        let env = self.envelope(
            FrontendCommand::LoginPlaneCli {
                plane_id: plane_id.clone(),
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.plane_awaiting_first_auth_notice.insert(plane_id);
        } else if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Sign-in unavailable",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Submit a user-pasted OAuth authorization code or redirect URL for a pending
    /// piped CLI login flow. NEVER logs, persists, or echoes `code`.
    pub fn submit_plane_login_code_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        code: String,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let trimmed = code.trim().to_owned();
        if trimmed.is_empty() {
            return Err(ProtocolErrorDto {
                code: "empty_login_code".to_owned(),
                message: "Paste the authorization code or redirect URL first.".to_owned(),
                retryable: true,
                ..Default::default()
            });
        }
        let env = self.envelope(
            FrontendCommand::SubmitPlaneLoginCode {
                plane_id,
                code: trimmed,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(ref err) = res {
            if err.code != "empty_login_code" {
                self.push_toast(
                    ToastTone::Error,
                    "Sign-in unavailable",
                    Some(err.message.clone()),
                    Some(SoundCue::Error),
                    cx,
                );
            }
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Cancel an active piped CLI login flow and reset URL dedup tracking.
    pub fn cancel_plane_login_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        self.opened_plane_login_urls.remove(&plane_id);
        self.plane_login_pending.remove(&plane_id);
        let env = self.envelope(FrontendCommand::CancelPlaneLogin { plane_id }, None);
        let res = self.runtime.dispatch_result(env);
        if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not cancel sign-in",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Persist (or clear when `None`/empty) a binary path override for `plane_id`.
    pub fn save_plane_binary_override(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        raw_path: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let next = self
            .bootstrap
            .settings
            .plane_binaries
            .clone()
            .with_plane_override(&plane_id, raw_path);
        let env = self.envelope(
            FrontendCommand::SettingsUpdate {
                patch: SettingsPatchDto {
                    plane_binaries: Some(next.clone()),
                    ..Default::default()
                },
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.bootstrap.settings.plane_binaries = next;
            self.plane_auth_required.remove(&plane_id);
            self.plane_redetecting = true;
            let _ = self.plane_updates.remove(&plane_id);
            self.cached_planes = self.runtime.available_planes();
            self.sync_cached_planes_from_updates();
            self.push_toast(ToastTone::Ok, "Binary path updated", None, None, cx);
        } else if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not save binary path",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Re-run local plane availability and CLI `--version` probes (zero network calls).
    pub fn redetect_planes_with_cx(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        if self.plane_redetecting {
            return Ok(());
        }
        self.plane_redetecting = true;
        self.plane_auth_required.clear();
        self.plane_login_pending.clear();
        let env = self.envelope(FrontendCommand::RedetectPlanes, None);
        let res = self.runtime.dispatch_result(env);
        if res.is_err() {
            self.plane_redetecting = false;
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Whether any session currently has an active streaming turn on `plane_id`.
    pub fn is_plane_streaming(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        self.snapshot
            .sessions
            .iter()
            .any(|s| s.active_request_id.is_some() && &s.plane_id == plane_id)
    }

    /// Trigger a manual, non-blocking version check for installed external planes.
    pub fn check_plane_updates_with_cx(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        if self.plane_updates_checking {
            return Ok(());
        }
        if self.local_only {
            return Ok(());
        }
        self.plane_updates_checking = true;
        let env = self.envelope(FrontendCommand::CheckPlaneUpdates, None);
        let res = self.runtime.dispatch_result(env);
        if res.is_err() {
            self.plane_updates_checking = false;
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Dispatch an explicit user-clicked CLI upgrade for `plane_id`.
    pub fn update_plane_cli_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let env = self.envelope(FrontendCommand::UpdatePlaneCli { plane_id }, None);
        let res = self.runtime.dispatch_result(env);
        cx.notify();
        res.map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn set_plane_updates_for_test(
        &mut self,
        updates: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>,
        cx: &mut Context<Self>,
    ) {
        self.plane_updates_checking = updates
            .values()
            .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
        self.apply_plane_updates_metadata(&updates, Some(cx));
        self.sync_plane_login_flows(&updates, cx);
        self.plane_updates = updates;
        self.sync_cached_planes_from_updates();
        cx.notify();
    }

    fn begin_manual_model_refresh(&mut self, pid: &skarn_protocol::PlaneId) {
        self.cancel_plane_refresh_notice_timer(pid);
        self.manual_model_refresh_pending.insert(pid.clone());
        self.plane_models_refreshing.insert(pid.clone());
        self.plane_refresh_status
            .insert(pid.clone(), "Refreshing…".to_owned());
    }

    #[cfg(test)]
    pub(crate) fn mark_manual_model_refresh_for_test(&mut self, pid: skarn_protocol::PlaneId) {
        self.begin_manual_model_refresh(&pid);
    }

    /// Re-query live auth status and models for a single plane (or all planes when `None`)
    /// off the UI thread. Deduplicates duplicate clicks while already in flight.
    pub fn refresh_plane_models_with_cx(
        &mut self,
        plane_id: Option<skarn_protocol::PlaneId>,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let mut marked: Vec<skarn_protocol::PlaneId> = Vec::new();
        if let Some(ref pid) = plane_id {
            if self.plane_models_refreshing.contains(pid) {
                return Ok(());
            }
            self.begin_manual_model_refresh(pid);
            marked.push(pid.clone());
        } else {
            let candidates: Vec<skarn_protocol::PlaneId> = self
                .cached_planes
                .iter()
                .filter(|p| !p.id.is_native_skarn() && p.available)
                .map(|p| p.id.clone())
                .collect();
            for pid in candidates {
                if !self.plane_models_refreshing.contains(&pid) {
                    self.begin_manual_model_refresh(&pid);
                    marked.push(pid);
                }
            }
        }
        let env = self.envelope(FrontendCommand::RefreshPlaneModels { plane_id }, None);
        let res = self.runtime.dispatch_result(env);
        if let Err(ref err) = res {
            for pid in marked {
                self.manual_model_refresh_pending.remove(&pid);
                self.plane_models_refreshing.remove(&pid);
                self.plane_refresh_status
                    .insert(pid, format!("Refresh failed: {}", err.message));
            }
        }
        cx.notify();
        res.map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn set_cached_planes_for_test(
        &mut self,
        planes: Vec<skarn_protocol::PlaneDescriptor>,
        cx: &mut Context<Self>,
    ) {
        self.cached_planes = planes;
        self.sync_cached_planes_from_updates();
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_plane_installs_for_test(
        &mut self,
        installs: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneInstallState>,
        cx: &mut Context<Self>,
    ) {
        self.plane_installs = installs;
        self.sync_cached_planes_from_updates();
        cx.notify();
    }
}
