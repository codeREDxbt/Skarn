use skarn_protocol::{
    BootstrapState, CommandResultDto, CoreInstanceId, FrontendCommand, FrontendEvent,
    ProtocolErrorDto, RequestId, SessionId, SettingsPatchDto,
};
use std::{path::PathBuf, sync::Arc};

use crate::sessions::SessionEngine;

use super::event_log::EventLog;
use super::settings_helpers::{
    clear_plane_binary_override, set_plane_binary_override, settings_view_with_decisions,
};
use super::SkarnRuntime;

impl SkarnRuntime {
    /// Core epoch accessor retained for reconnect/event adapter wiring.
    #[allow(dead_code)]
    pub fn core_instance_id(&self) -> CoreInstanceId {
        self.log.core_instance_id()
    }

    /// The Z3 seams the boot probe and tests reach in through.
    pub fn event_log(&self) -> Arc<EventLog> {
        Arc::clone(&self.log)
    }
    pub fn sessions(&self) -> Arc<SessionEngine> {
        Arc::clone(&self.sessions)
    }
    fn enrich_plane_descriptor(
        &self,
        mut desc: skarn_protocol::PlaneDescriptor,
    ) -> skarn_protocol::PlaneDescriptor {
        if desc.id.is_native_skarn() {
            desc.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
            return desc;
        }
        if !desc.available {
            desc.auth_state = skarn_protocol::PlaneAuthState::NotInstalled;
            desc.models.clear();
            desc.slash_commands.clear();
            desc.account_label = None;
            return desc;
        }
        let cached = self.plane_updater.cached_discovery(&desc.id);
        let update = self.plane_updater.update_for(&desc.id);
        match (cached, update) {
            (Some(c), Some(u)) => {
                if c.auth_state != skarn_protocol::PlaneAuthState::Unknown
                    || u.auth_state == skarn_protocol::PlaneAuthState::Unknown
                {
                    desc.auth_state = c.auth_state;
                    desc.models = c.models;
                    desc.account_label = c.account_label;
                    desc.slash_commands = if !c.slash_commands.is_empty() {
                        c.slash_commands
                    } else {
                        u.slash_commands
                    };
                } else {
                    desc.auth_state = u.auth_state;
                    desc.models = u.available_models;
                    desc.account_label = u.account_label;
                    desc.slash_commands = if !u.slash_commands.is_empty() {
                        u.slash_commands
                    } else {
                        c.slash_commands
                    };
                }
            }
            (Some(c), None) => {
                desc.auth_state = c.auth_state;
                desc.models = c.models;
                desc.account_label = c.account_label;
                desc.slash_commands = c.slash_commands;
            }
            (None, Some(u)) => {
                desc.auth_state = u.auth_state;
                desc.models = u.available_models;
                desc.account_label = u.account_label;
                desc.slash_commands = u.slash_commands;
            }
            (None, None) => {}
        }
        if matches!(
            desc.auth_state,
            skarn_protocol::PlaneAuthState::AuthRequired
                | skarn_protocol::PlaneAuthState::NotInstalled
        ) {
            desc.models.clear();
            desc.slash_commands.clear();
            desc.account_label = None;
        }
        desc
    }
    pub(super) fn plane_descriptor(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Option<skarn_protocol::PlaneDescriptor> {
        self.sessions
            .planes()
            .get(plane_id)
            .map(|p| self.enrich_plane_descriptor(p.descriptor()))
    }
    fn is_plane_ready(desc: &skarn_protocol::PlaneDescriptor) -> bool {
        desc.available
            && !matches!(
                desc.auth_state,
                skarn_protocol::PlaneAuthState::AuthRequired
                    | skarn_protocol::PlaneAuthState::NotInstalled
            )
    }
    /// Resolve `(resolved_plane_id, matched_requested)` for session creation.
    /// Falls back cleanly to `native_skarn` when the requested or persisted plane
    /// is unregistered, uninstalled, or `AuthRequired`.
    fn resolve_session_creation_plane(
        &self,
        explicit_plane: Option<&skarn_protocol::PlaneId>,
    ) -> (skarn_protocol::PlaneId, bool) {
        let candidate = explicit_plane.cloned().or_else(|| {
            let raw = self
                .settings
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .last_execution_plane
                .clone()?;
            skarn_protocol::PlaneId::new(raw).ok()
        });
        let Some(requested) = candidate else {
            return (skarn_protocol::PlaneId::native_skarn(), true);
        };
        if requested.is_native_skarn() {
            return (skarn_protocol::PlaneId::native_skarn(), true);
        }
        if self
            .plane_descriptor(&requested)
            .is_some_and(|desc| Self::is_plane_ready(&desc))
        {
            (requested, true)
        } else {
            (skarn_protocol::PlaneId::native_skarn(), false)
        }
    }
    /// Return the effective default execution plane seeded from persisted
    /// `settings.last_execution_plane`, falling back to `native_skarn` when
    /// uninstalled or `AuthRequired`.
    pub fn effective_default_plane(&self) -> skarn_protocol::PlaneId {
        self.resolve_session_creation_plane(None).0
    }
    /// Persist the last-selected execution plane in `settings.json` without
    /// creating a session.
    pub fn set_last_execution_plane(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Result<BootstrapState, ProtocolErrorDto> {
        self.apply_settings_update(
            SettingsPatchDto {
                last_execution_plane: Some(plane_id.as_str().to_owned()),
                ..Default::default()
            },
            None,
        )
    }
    pub(super) fn guard_plane_usage_snapshot(
        &self,
        mut snap: skarn_protocol::PlaneUsageSnapshotDto,
    ) -> skarn_protocol::PlaneUsageSnapshotDto {
        if snap.plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
            let desc = self.plane_descriptor(&snap.plane_id);
            let is_authenticated = desc
                .as_ref()
                .is_some_and(|d| d.auth_state == skarn_protocol::PlaneAuthState::Authenticated);
            let has_login_prompt = snap
                .note
                .as_deref()
                .is_some_and(|n| n.to_ascii_lowercase().contains("agy acp --login"));
            if is_authenticated
                && (snap.status == skarn_protocol::PlaneUsageStatus::AuthRequired
                    || has_login_prompt)
            {
                snap.status = skarn_protocol::PlaneUsageStatus::Unavailable;
                snap.groups.clear();
                if snap.plan_label.is_none() {
                    snap.plan_label = desc.and_then(|d| {
                        d.account_label
                            .filter(|l| !l.eq_ignore_ascii_case("Google OAuth (isolated)"))
                    });
                }
                snap.note = Some("Quota meter unavailable in isolated ACP mode".to_owned());
            }
        }
        snap
    }
    pub(super) fn finalize_new_session(
        &self,
        session_id: &SessionId,
        explicit_plane: Option<skarn_protocol::PlaneId>,
        model_id: Option<String>,
        reasoning_effort: Option<String>,
    ) -> Result<(), ProtocolErrorDto> {
        let (resolved_plane, matched_requested) =
            self.resolve_session_creation_plane(explicit_plane.as_ref());
        if !resolved_plane.is_native_skarn() {
            self.sessions
                .set_session_plane(session_id, resolved_plane)?;
        }
        if matched_requested {
            if let Some(trimmed_model) =
                model_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                self.sessions.set_active_session_model(trimmed_model);
            }
        }
        if let Some(effort) = reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.sessions
                .set_session_reasoning_effort(session_id, Some(effort.to_owned()))?;
        }
        Ok(())
    }
    /// List all registered execution planes (`NativeSkarn` first, then sorted by id).
    pub fn available_planes(&self) -> Vec<skarn_protocol::PlaneDescriptor> {
        self.sessions
            .available_planes()
            .into_iter()
            .map(|d| self.enrich_plane_descriptor(d))
            .collect()
    }
    /// Return the current cached, secret-free usage snapshots across all registered planes.
    pub fn plane_usage_map(
        &self,
    ) -> std::collections::BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUsageSnapshotDto>
    {
        self.sessions
            .plane_usage_map()
            .into_iter()
            .map(|(id, snap)| (id, self.guard_plane_usage_snapshot(snap)))
            .collect()
    }
    /// Return the current cached, secret-free usage snapshot for a single plane.
    pub fn plane_usage(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> skarn_protocol::PlaneUsageSnapshotDto {
        self.guard_plane_usage_snapshot(self.sessions.plane_usage(plane_id))
    }
    /// Trigger a non-blocking TTL-cached background usage refresh (`force = false`).
    /// Coalesces with any in-flight probe and honors `USAGE_CACHE_TTL` (60s).
    pub fn refresh_plane_usage_if_stale(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Result<(), ProtocolErrorDto> {
        self.sessions.refresh_plane_usage(
            self.event_log(),
            plane_id,
            false,
            self.workspace_root_path(),
        )
    }
    /// Access the external plane CLI updater (used by offline tests to inject fake CLIs/URLs).
    pub fn plane_updater(&self) -> Arc<crate::plane_updater::PlaneUpdater> {
        Arc::clone(&self.plane_updater)
    }
    /// Return the current cached external plane CLI version/update status map.
    pub fn plane_updates_map(
        &self,
    ) -> std::collections::BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>
    {
        self.plane_updater.snapshot()
    }
    /// Return the current cached external plane CLI install state map.
    pub fn plane_installs_map(
        &self,
    ) -> std::collections::BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneInstallState>
    {
        self.plane_installer.snapshot()
    }
    /// Resolve a plane descriptor by id, falling back to `NativeSkarn` when unavailable.
    pub fn resolve_plane(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> skarn_protocol::PlaneDescriptor {
        let desc = self
            .sessions
            .planes()
            .resolve_for_session(plane_id)
            .map(|r| r.plane.descriptor())
            .unwrap_or_else(|_| skarn_protocol::PlaneDescriptor::native_skarn());
        self.enrich_plane_descriptor(desc)
    }
    /// Resolve the active execution plane descriptor for `session_id`.
    pub fn session_plane(
        &self,
        session_id: &skarn_protocol::SessionId,
    ) -> skarn_protocol::PlaneDescriptor {
        let desc = self
            .sessions
            .resolve_session_plane(session_id)
            .map(|r| r.plane.descriptor())
            .unwrap_or_else(|_| skarn_protocol::PlaneDescriptor::native_skarn());
        self.enrich_plane_descriptor(desc)
    }

    /// Cancel a single running subagent by ID without killing its siblings or parent turn.
    pub fn cancel_subagent(&self, id: &str) -> bool {
        self.sessions.cancel_subagent(id)
    }

    pub(super) fn dispatch_plane_command(
        &self,
        command: FrontendCommand,
        request_id: RequestId,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        match command {
            FrontendCommand::SetSessionPlane {
                session_id,
                plane_id,
            } => {
                self.sessions.set_session_plane(&session_id, plane_id)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RefreshPlaneUsage { plane_id } => {
                self.sessions.refresh_plane_usage(
                    self.event_log(),
                    &plane_id,
                    true,
                    self.workspace_root_path(),
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::CheckPlaneUpdates => {
                self.plane_updater
                    .check_all_updates(self.event_log(), self.trust.effective_local_only());
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RedetectPlanes => {
                self.plane_updater
                    .probe_local_plane_versions(self.event_log());
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RefreshPlaneModels { plane_id } => {
                self.plane_updater
                    .refresh_plane_models(self.event_log(), plane_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::UpdatePlaneCli { plane_id } => {
                let install_root = self
                    .settings
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .plane_install_root
                    .as_deref()
                    .map(PathBuf::from);
                self.plane_updater.start_plane_update_with_policy(
                    &self.sessions,
                    self.event_log(),
                    &plane_id,
                    self.trust.effective_local_only(),
                    install_root,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::InstallPlaneCli {
                plane_id,
                target_dir,
            } => {
                let app_data_dir = self.hot_exit_app_data_dir();
                let default_root = crate::plane_installer::default_tools_dir(&app_data_dir);
                let configured_root = self
                    .settings
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .plane_install_root
                    .clone();
                let explicit_root = target_dir
                    .as_deref()
                    .and_then(|s| skarn_settings::sanitize_plane_install_root(Some(s)))
                    .or(configured_root);
                let use_custom_root = explicit_root.is_some();
                let resolved_root = explicit_root.map(PathBuf::from).unwrap_or(default_root);

                let layout_store = Arc::clone(&self.layout_store);
                let settings_io_lock = Arc::clone(&self.settings_io_lock);
                let sessions = Arc::clone(&self.sessions);
                let plane_updater = Arc::clone(&self.plane_updater);
                let settings_view = Arc::clone(&self.settings);
                let trust = Arc::clone(&self.trust);
                let laya_manager = Arc::clone(&self.laya_manager);
                let laya_last_self_test = Arc::clone(&self.laya_last_self_test);
                let log = self.event_log();
                let log_for_cb = Arc::clone(&log);
                let app_data_cb = app_data_dir.clone();
                let persist_settings = self.persist_settings;

                self.plane_installer.start_install(
                    log,
                    &plane_id,
                    resolved_root,
                    use_custom_root,
                    self.trust.effective_local_only(),
                    move |installed_pid, resolved_path| {
                        let path_str = skarn_fs::display_path(&resolved_path);
                        let _guard = settings_io_lock.lock().unwrap_or_else(|p| p.into_inner());
                        let mut updated = layout_store.load_settings().unwrap_or_default();
                        set_plane_binary_override(
                            &mut updated.plane_binaries,
                            &installed_pid,
                            path_str,
                        );
                        if persist_settings {
                            let _ = layout_store.save_settings(&updated);
                        }
                        sessions
                            .planes()
                            .apply_binary_overrides(&updated.plane_binaries);
                        plane_updater.set_user_binary_overrides(&updated.plane_binaries);
                        let last_test = laya_last_self_test
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone();
                        let next_view = settings_view_with_decisions(
                            &updated,
                            &trust,
                            Some(sessions.as_ref()),
                            Some(laya_manager.as_ref()),
                            last_test,
                            Some(app_data_cb.as_path()),
                        );
                        *settings_view.lock().unwrap_or_else(|p| p.into_inner()) = next_view;
                        drop(_guard);
                        plane_updater.probe_local_plane_versions(log_for_cb);
                    },
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::LoginPlaneCli { plane_id } => {
                if self.trust.effective_local_only() {
                    return Err(ProtocolErrorDto::new(
                        "local_only_mode",
                        "Sign-in is disabled in Local-only privacy mode.",
                        false,
                    ));
                }
                let display_name = crate::plane_installer::managed_plane_display_name(&plane_id);
                let Some(exe) = self.plane_updater.resolve_executable(&plane_id) else {
                    return Err(ProtocolErrorDto::new(
                        "execution_plane_unavailable",
                        format!("{display_name} is not installed yet. Click Install first."),
                        false,
                    ));
                };
                if plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                    let profile = crate::plane_discovery::antigravity_profile_paths(
                        &self.hot_exit_app_data_dir(),
                    );
                    let _ = crate::plane_discovery::ensure_antigravity_profile_dirs(&profile);
                    self.plane_login.start_antigravity_login(
                        Arc::clone(&self.plane_updater),
                        self.event_log(),
                        exe,
                        profile,
                        self.trust.effective_local_only(),
                    )?;
                    return Ok(CommandResultDto::Ack(self.command_ack()));
                }
                let Some(command) = crate::plane_installer::build_plane_login_command_for_profile(
                    &plane_id, &exe, None,
                ) else {
                    return Err(ProtocolErrorDto::new(
                        "unsupported_plane_login",
                        "One-click sign-in is only supported for external coding planes.",
                        false,
                    ));
                };
                self.record_event(
                    FrontendEvent::PlaneLoginCommandReady { plane_id, command },
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SubmitPlaneLoginCode { plane_id, code } => {
                if self.trust.effective_local_only() {
                    return Err(ProtocolErrorDto::new(
                        "local_only_mode",
                        "Sign-in is disabled in Local-only privacy mode.",
                        false,
                    ));
                }
                if plane_id.as_str() != skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                    return Err(ProtocolErrorDto::new(
                        "unsupported_plane_login",
                        "Inline code submission is only supported for Antigravity sign-in.",
                        false,
                    ));
                }
                self.plane_login.submit_code(
                    &self.plane_updater,
                    &self.event_log(),
                    &plane_id,
                    &code,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::CancelPlaneLogin { plane_id } => {
                self.plane_login
                    .cancel_login(&self.plane_updater, &self.event_log(), &plane_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::UninstallPlaneCli { plane_id } => {
                // Intentionally allowed when `local_only == true` (removing local files is offline).
                if plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                    self.plane_login.cancel_login(
                        &self.plane_updater,
                        &self.event_log(),
                        &plane_id,
                    );
                }
                let display_name = crate::plane_installer::managed_plane_display_name(&plane_id);
                let Some(exe) = self.plane_updater.resolve_executable(&plane_id) else {
                    return Err(ProtocolErrorDto::new(
                        "execution_plane_unavailable",
                        format!("{display_name} is not installed."),
                        false,
                    ));
                };
                let custom_install_root = self
                    .settings
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .plane_install_root
                    .as_deref()
                    .map(PathBuf::from);
                let layout_store = Arc::clone(&self.layout_store);
                let settings_io_lock = Arc::clone(&self.settings_io_lock);
                let sessions = Arc::clone(&self.sessions);
                let plane_updater = Arc::clone(&self.plane_updater);
                let settings_view = Arc::clone(&self.settings);
                let trust = Arc::clone(&self.trust);
                let laya_manager = Arc::clone(&self.laya_manager);
                let laya_last_self_test = Arc::clone(&self.laya_last_self_test);
                let log = self.event_log();
                let log_for_cb = Arc::clone(&log);
                let app_data_cb = self.hot_exit_app_data_dir();
                let persist_settings = self.persist_settings;

                self.plane_installer.start_uninstall(
                    &self.sessions,
                    log,
                    &plane_id,
                    &exe,
                    custom_install_root,
                    move |uninstalled_pid| {
                        let _guard = settings_io_lock.lock().unwrap_or_else(|p| p.into_inner());
                        let mut updated = layout_store.load_settings().unwrap_or_default();
                        clear_plane_binary_override(&mut updated.plane_binaries, &uninstalled_pid);
                        if persist_settings {
                            let _ = layout_store.save_settings(&updated);
                        }
                        sessions
                            .planes()
                            .apply_binary_overrides(&updated.plane_binaries);
                        plane_updater.set_user_binary_overrides(&updated.plane_binaries);
                        plane_updater.clear_plane_state(&uninstalled_pid);
                        if uninstalled_pid.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                            let profile = crate::plane_discovery::antigravity_profile_paths(
                                app_data_cb.as_path(),
                            );
                            let _ = crate::plane_discovery::clear_antigravity_usage_home(&profile);
                        }
                        let last_test = laya_last_self_test
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone();
                        let next_view = settings_view_with_decisions(
                            &updated,
                            &trust,
                            Some(sessions.as_ref()),
                            Some(laya_manager.as_ref()),
                            last_test,
                            Some(app_data_cb.as_path()),
                        );
                        *settings_view.lock().unwrap_or_else(|p| p.into_inner()) = next_view;
                        drop(_guard);
                        plane_updater.probe_local_plane_versions(log_for_cb);
                    },
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            other => Err(crate::adapter::unsupported(&other)),
        }
    }
}
