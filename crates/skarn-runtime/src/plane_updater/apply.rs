use std::path::PathBuf;
use std::sync::Arc;

use skarn_protocol::{
    PlaneAuthState, PlaneId, PlaneUpdateInfoDto, PlaneUpdateState, ProtocolErrorDto,
};

use crate::cli_process::{run_bounded_cli_probe, sanitize_diagnostic_text};
use crate::sessions::SessionEngine;
use crate::state::EventLog;

use super::discovery_sync::sync_discovery_into_entry;
use super::probe::probe_installed_version;
use super::updater::PlaneUpdater;
use super::version::{
    concise_error_line, is_newer_version, looks_like_codex_self_update_unsupported,
    sanitize_branding,
};
use super::{
    is_managed_plane, now_epoch_secs, plane_display_name, CODEX_MANUAL_UPDATE_CMD,
    MAX_UPDATE_OUTPUT_BYTES,
};

struct UpdateClaimGuard {
    engine: Arc<SessionEngine>,
    plane_id: PlaneId,
}

impl Drop for UpdateClaimGuard {
    fn drop(&mut self) {
        self.engine.planes().finish_plane_update(&self.plane_id);
    }
}

impl PlaneUpdater {
    /// Execute an explicit, user-initiated CLI update for `plane_id`.
    ///
    /// - Rejects active streaming turns on `plane_id` with `session_busy`.
    /// - Deduplicates concurrent updates for the same `plane_id`.
    /// - Closes idle persistent subprocesses for `plane_id` BEFORE invoking
    ///   the vendor update command so Windows does not fail on locked binaries.
    /// - Enforces a hard wall-clock timeout and full process-tree teardown.
    pub fn start_plane_update(
        self: &Arc<Self>,
        engine: &Arc<SessionEngine>,
        log: Arc<EventLog>,
        plane_id: &PlaneId,
    ) -> Result<(), ProtocolErrorDto> {
        self.start_plane_update_with_policy(engine, log, plane_id, false, None)
    }

    /// Execute an explicit, user-initiated CLI update for `plane_id`, honoring
    /// `local_only` mode and updating custom `install_root` / `--prefix` installs in place.
    pub fn start_plane_update_with_policy(
        self: &Arc<Self>,
        engine: &Arc<SessionEngine>,
        log: Arc<EventLog>,
        plane_id: &PlaneId,
        local_only: bool,
        install_root: Option<PathBuf>,
    ) -> Result<(), ProtocolErrorDto> {
        if local_only {
            return Err(ProtocolErrorDto::new(
                "local_only_mode",
                "CLI updates are disabled in Local-only privacy mode.",
                false,
            ));
        }
        if !is_managed_plane(plane_id) {
            return Err(ProtocolErrorDto::new(
                "unsupported_plane_update",
                "In-app CLI updates are only supported for external coding planes.",
                false,
            ));
        }

        // Atomic busy / duplicate-update claim.
        let claimed = engine.try_claim_plane_update(plane_id)?;
        if !claimed {
            // Another update is already in flight for this plane — deduplicate cleanly.
            return Ok(());
        }
        let guard = UpdateClaimGuard {
            engine: Arc::clone(engine),
            plane_id: plane_id.clone(),
        };

        let config = self
            .config
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let display_name = plane_display_name(plane_id);
        let Some(cli_exe) = config.resolve_executable(plane_id) else {
            drop(guard);
            return Err(ProtocolErrorDto::new(
                "execution_plane_unavailable",
                format!("{display_name} is not installed on PATH."),
                false,
            ));
        };

        let (update_program, update_args) = match config.update_command_with_install_root(
            plane_id,
            &cli_exe,
            install_root.as_deref(),
        ) {
            Ok(pair) => pair,
            Err(manual_cmd) => {
                drop(guard);
                let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
                let prev = map.get(plane_id).cloned();
                let login_flow = flows.get(plane_id).cloned();
                map.insert(
                    plane_id.clone(),
                    PlaneUpdateInfoDto {
                        plane_id: plane_id.clone(),
                        installed_version: prev.as_ref().and_then(|p| p.installed_version.clone()),
                        latest_version: prev.as_ref().and_then(|p| p.latest_version.clone()),
                        state: PlaneUpdateState::ManualRequired,
                        can_self_update: false,
                        manual_command: Some(manual_cmd),
                        message: Some("Update via npm or your package manager".to_owned()),
                        checked_at_epoch_secs: Some(now_epoch_secs()),
                        auth_state: prev
                            .as_ref()
                            .map(|p| p.auth_state)
                            .unwrap_or(PlaneAuthState::Unknown),
                        available_models: prev
                            .as_ref()
                            .map(|p| p.available_models.clone())
                            .unwrap_or_default(),
                        slash_commands: prev
                            .as_ref()
                            .map(|p| p.slash_commands.clone())
                            .unwrap_or_default(),
                        account_label: prev.as_ref().and_then(|p| p.account_label.clone()),
                        models_refreshing: prev.as_ref().is_some_and(|p| p.models_refreshing),
                        last_refresh_status: prev
                            .as_ref()
                            .and_then(|p| p.last_refresh_status.clone()),
                        login_flow,
                    },
                );
                drop(flows);
                drop(map);
                self.emit_snapshot(&log);
                return Ok(());
            }
        };

        // Mark `Updating` before returning so the UI reflects progress immediately.
        let prev_info = {
            let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
            let flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
            let prev = map.get(plane_id).cloned();
            let login_flow = flows.get(plane_id).cloned();
            map.insert(
                plane_id.clone(),
                PlaneUpdateInfoDto {
                    plane_id: plane_id.clone(),
                    installed_version: prev.as_ref().and_then(|p| p.installed_version.clone()),
                    latest_version: prev.as_ref().and_then(|p| p.latest_version.clone()),
                    state: PlaneUpdateState::Updating,
                    can_self_update: true,
                    manual_command: None,
                    message: Some(format!("Updating {display_name}…")),
                    checked_at_epoch_secs: prev.as_ref().and_then(|p| p.checked_at_epoch_secs),
                    auth_state: prev
                        .as_ref()
                        .map(|p| p.auth_state)
                        .unwrap_or(PlaneAuthState::Unknown),
                    available_models: prev
                        .as_ref()
                        .map(|p| p.available_models.clone())
                        .unwrap_or_default(),
                    slash_commands: prev
                        .as_ref()
                        .map(|p| p.slash_commands.clone())
                        .unwrap_or_default(),
                    account_label: prev.as_ref().and_then(|p| p.account_label.clone()),
                    models_refreshing: prev.as_ref().is_some_and(|p| p.models_refreshing),
                    last_refresh_status: prev.as_ref().and_then(|p| p.last_refresh_status.clone()),
                    login_flow,
                },
            );
            prev
        };
        self.emit_snapshot(&log);

        let updater = Arc::clone(self);
        let target_plane_id = plane_id.clone();
        let engine_for_task = Arc::clone(engine);
        let app_data_dir = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let extra_env =
            Self::effective_extra_env(&config, app_data_dir.as_deref(), &target_plane_id);
        let version_args = config.version_args(&target_plane_id);
        let probe_timeout = config.probe_timeout;
        let update_timeout = config.update_timeout;

        crate::async_rt::spawn(async move {
            let _claim_guard = guard;

            // Close all idle persistent subprocesses for this plane BEFORE updating
            // so Windows releases locked executables (`codex app-server`, `agy acp`, `gemini --acp`).
            engine_for_task
                .planes()
                .close_all_sessions_for(&target_plane_id)
                .await;

            let env_refs: Vec<(&str, &str)> = extra_env
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let cwd = std::env::temp_dir();

            let prev_auth = prev_info
                .as_ref()
                .map(|p| p.auth_state)
                .unwrap_or(PlaneAuthState::Unknown);
            let prev_models = prev_info
                .as_ref()
                .map(|p| p.available_models.clone())
                .unwrap_or_default();
            let prev_slash_commands = prev_info
                .as_ref()
                .map(|p| p.slash_commands.clone())
                .unwrap_or_default();
            let prev_account = prev_info.as_ref().and_then(|p| p.account_label.clone());
            let prev_refresh_status = prev_info
                .as_ref()
                .and_then(|p| p.last_refresh_status.clone());
            let mut next_info = match run_bounded_cli_probe(
                &update_program,
                &update_args,
                &cwd,
                &env_refs,
                update_timeout,
                MAX_UPDATE_OUTPUT_BYTES,
            )
            .await
            {
                Ok(output) if output.timed_out => PlaneUpdateInfoDto {
                    plane_id: target_plane_id.clone(),
                    installed_version: prev_info.as_ref().and_then(|p| p.installed_version.clone()),
                    latest_version: prev_info.as_ref().and_then(|p| p.latest_version.clone()),
                    state: PlaneUpdateState::Failed,
                    can_self_update: true,
                    manual_command: None,
                    message: Some(format!(
                        "{display_name} update timed out after {}s and was terminated.",
                        update_timeout.as_secs()
                    )),
                    checked_at_epoch_secs: Some(now_epoch_secs()),
                    auth_state: prev_auth,
                    available_models: prev_models,
                    slash_commands: prev_slash_commands,
                    account_label: prev_account,
                    models_refreshing: false,
                    last_refresh_status: prev_refresh_status,
                    login_flow: None,
                },
                Ok(output) if output.success => {
                    // Re-probe `<cli> --version` to verify the updated installation truthfully.
                    let reprobed = probe_installed_version(
                        &cli_exe,
                        &version_args,
                        &cwd,
                        &env_refs,
                        probe_timeout,
                    )
                    .await;
                    let latest = prev_info.as_ref().and_then(|p| p.latest_version.clone());
                    let prev_ver = prev_info.as_ref().and_then(|p| p.installed_version.clone());
                    match reprobed {
                        Some(new_ver) => {
                            let still_older = latest
                                .as_deref()
                                .is_some_and(|lat| is_newer_version(&new_ver, lat));
                            if still_older {
                                PlaneUpdateInfoDto {
                                    plane_id: target_plane_id.clone(),
                                    installed_version: Some(new_ver.clone()),
                                    latest_version: latest,
                                    state: PlaneUpdateState::UpdateAvailable,
                                    can_self_update: true,
                                    manual_command: None,
                                    message: Some(format!(
                                        "{display_name} update finished, still on {new_ver}."
                                    )),
                                    checked_at_epoch_secs: Some(now_epoch_secs()),
                                    auth_state: prev_auth,
                                    available_models: prev_models,
                                    slash_commands: prev_slash_commands,
                                    account_label: prev_account,
                                    models_refreshing: false,
                                    last_refresh_status: prev_refresh_status,
                                    login_flow: None,
                                }
                            } else {
                                PlaneUpdateInfoDto {
                                    plane_id: target_plane_id.clone(),
                                    installed_version: Some(new_ver.clone()),
                                    latest_version: latest.or_else(|| Some(new_ver.clone())),
                                    state: PlaneUpdateState::UpToDate,
                                    can_self_update: true,
                                    manual_command: None,
                                    message: Some(format!("Updated {display_name} to {new_ver}")),
                                    checked_at_epoch_secs: Some(now_epoch_secs()),
                                    auth_state: prev_auth,
                                    available_models: prev_models,
                                    slash_commands: prev_slash_commands,
                                    account_label: prev_account,
                                    models_refreshing: false,
                                    last_refresh_status: prev_refresh_status,
                                    login_flow: None,
                                }
                            }
                        }
                        None => PlaneUpdateInfoDto {
                            plane_id: target_plane_id.clone(),
                            installed_version: prev_ver,
                            latest_version: latest,
                            state: PlaneUpdateState::Updated,
                            can_self_update: true,
                            manual_command: None,
                            message: Some(format!("{display_name} update completed.")),
                            checked_at_epoch_secs: Some(now_epoch_secs()),
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: false,
                            last_refresh_status: prev_refresh_status,
                            login_flow: None,
                        },
                    }
                }
                Ok(output) => {
                    let combined = if output.stderr.trim().is_empty() {
                        output.stdout.as_str()
                    } else {
                        output.stderr.as_str()
                    };
                    let combined_all = format!("{}\n{}", output.stdout, output.stderr);
                    if target_plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID
                        && combined_all
                            .to_ascii_lowercase()
                            .contains("update already in progress")
                    {
                        PlaneUpdateInfoDto {
                            plane_id: target_plane_id.clone(),
                            installed_version: prev_info
                                .as_ref()
                                .and_then(|p| p.installed_version.clone()),
                            latest_version: prev_info
                                .as_ref()
                                .and_then(|p| p.latest_version.clone()),
                            state: PlaneUpdateState::UpdateAvailable,
                            can_self_update: true,
                            manual_command: None,
                            message: Some(
                                "An Antigravity update is already in progress. Check again shortly."
                                    .to_owned(),
                            ),
                            checked_at_epoch_secs: Some(now_epoch_secs()),
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: false,
                            last_refresh_status: prev_refresh_status,
                            login_flow: None,
                        }
                    } else if target_plane_id.as_str() == skarn_protocol::CODEX_APP_SERVER_PLANE_ID
                        && looks_like_codex_self_update_unsupported(&combined_all)
                    {
                        PlaneUpdateInfoDto {
                            plane_id: target_plane_id.clone(),
                            installed_version: prev_info
                                .as_ref()
                                .and_then(|p| p.installed_version.clone()),
                            latest_version: prev_info
                                .as_ref()
                                .and_then(|p| p.latest_version.clone()),
                            state: PlaneUpdateState::ManualRequired,
                            can_self_update: false,
                            manual_command: Some(CODEX_MANUAL_UPDATE_CMD.to_owned()),
                            message: Some(
                                "Install method does not support `codex update`.".to_owned(),
                            ),
                            checked_at_epoch_secs: Some(now_epoch_secs()),
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: false,
                            last_refresh_status: prev_refresh_status,
                            login_flow: None,
                        }
                    } else {
                        PlaneUpdateInfoDto {
                            plane_id: target_plane_id.clone(),
                            installed_version: prev_info
                                .as_ref()
                                .and_then(|p| p.installed_version.clone()),
                            latest_version: prev_info
                                .as_ref()
                                .and_then(|p| p.latest_version.clone()),
                            state: PlaneUpdateState::Failed,
                            can_self_update: true,
                            manual_command: None,
                            message: Some(concise_error_line(
                                display_name,
                                output.exit_code,
                                combined,
                            )),
                            checked_at_epoch_secs: Some(now_epoch_secs()),
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: false,
                            last_refresh_status: prev_refresh_status,
                            login_flow: None,
                        }
                    }
                }
                Err(err) => PlaneUpdateInfoDto {
                    plane_id: target_plane_id.clone(),
                    installed_version: prev_info.as_ref().and_then(|p| p.installed_version.clone()),
                    latest_version: prev_info.as_ref().and_then(|p| p.latest_version.clone()),
                    state: PlaneUpdateState::Failed,
                    can_self_update: true,
                    manual_command: None,
                    message: Some(sanitize_branding(&sanitize_diagnostic_text(&format!(
                        "{display_name} update failed to start: {err}"
                    )))),
                    checked_at_epoch_secs: Some(now_epoch_secs()),
                    auth_state: prev_auth,
                    available_models: prev_models,
                    slash_commands: prev_slash_commands,
                    account_label: prev_account,
                    models_refreshing: false,
                    last_refresh_status: prev_refresh_status,
                    login_flow: None,
                },
            };

            {
                let mut map = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = updater
                    .login_flows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if let Some(disc) = updater.discovery.get(&target_plane_id) {
                    let prev_state = next_info.state;
                    next_info.state = PlaneUpdateState::Unknown;
                    sync_discovery_into_entry(&mut next_info, &disc);
                    next_info.state = prev_state;
                }
                next_info.login_flow = flows.get(&target_plane_id).cloned();
                map.insert(target_plane_id, next_info);
            }
            updater.emit_snapshot(&log);
        });

        Ok(())
    }
}
