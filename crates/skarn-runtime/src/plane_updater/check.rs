use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;

use skarn_protocol::{
    PlaneAuthState, PlaneId, PlaneModelOptionDto, PlaneUpdateInfoDto, PlaneUpdateState,
};

use crate::state::EventLog;

use super::config::PlaneUpdaterConfig;
use super::discovery_sync::{normalize_auth_fields, sync_discovery_into_entry};
use super::probe::probe_installed_version;
use super::updater::PlaneUpdater;
use super::version::{is_newer_version, parse_metadata_response};
use super::{managed_plane_ids, now_epoch_secs, GEMINI_MANUAL_UPDATE_CMD, MAX_METADATA_BYTES};

impl PlaneUpdater {
    /// Trigger a single non-blocking version check across all installed external
    /// coding planes. Safe to call on startup: never spawns periodic timers,
    /// skips uninstalled planes, skips checks under `local_only`, and fails
    /// quietly without toast spam on offline/timeout/rate-limit errors.
    pub fn check_all_updates(self: &Arc<Self>, log: Arc<EventLog>, local_only: bool) {
        if local_only {
            return;
        }
        if self
            .check_in_flight
            .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
            .is_err()
        {
            return;
        }
        let updater = Arc::clone(self);
        let config = self
            .config
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let check_flag = Arc::clone(&self.check_in_flight);

        crate::async_rt::spawn(async move {
            struct CheckFlagGuard(Arc<AtomicBool>);
            impl Drop for CheckFlagGuard {
                fn drop(&mut self) {
                    self.0.store(false, AtomicOrdering::Release);
                }
            }
            let _flag_guard = CheckFlagGuard(check_flag);

            // Discover installed binaries on a blocking thread so startup never stalls.
            let discovery_cfg = config.clone();
            let discovered: Vec<(PlaneId, PathBuf)> = tokio::task::spawn_blocking(move || {
                managed_plane_ids()
                    .into_iter()
                    .filter_map(|pid| discovery_cfg.resolve_executable(&pid).map(|p| (pid, p)))
                    .collect()
            })
            .await
            .unwrap_or_default();

            let installed_set: std::collections::BTreeSet<PlaneId> =
                discovered.iter().map(|(pid, _)| pid.clone()).collect();

            // Mark installed (non-updating) planes as `Checking`; prune uninstalled non-updating entries.
            let mut changed = false;
            {
                let mut map = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = updater
                    .login_flows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                let prev_len = map.len();
                let mut keep_set = installed_set.clone();
                for (pid, info) in map.iter() {
                    if info.state == PlaneUpdateState::Updating {
                        keep_set.insert(pid.clone());
                    }
                }
                updater.discovery.clear_missing(&keep_set);
                map.retain(|pid, _| keep_set.contains(pid));
                if map.len() != prev_len {
                    changed = true;
                }
                for (pid, exe) in &discovered {
                    if let Some(existing) = map.get(pid) {
                        if existing.state == PlaneUpdateState::Updating {
                            continue;
                        }
                    }
                    let can_self_update = match pid.as_str() {
                        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
                            config.is_gemini_npm_updatable(exe)
                        }
                        _ => true,
                    };
                    let prev_installed = map.get(pid).and_then(|e| e.installed_version.clone());
                    let prev_latest = map.get(pid).and_then(|e| e.latest_version.clone());
                    let prev_checked = map.get(pid).and_then(|e| e.checked_at_epoch_secs);
                    let prev_auth = map
                        .get(pid)
                        .map(|e| e.auth_state)
                        .unwrap_or(PlaneAuthState::Unknown);
                    let prev_models = map
                        .get(pid)
                        .map(|e| e.available_models.clone())
                        .unwrap_or_default();
                    let prev_slash_commands = map
                        .get(pid)
                        .map(|e| e.slash_commands.clone())
                        .unwrap_or_default();
                    let prev_account = map.get(pid).and_then(|e| e.account_label.clone());
                    let prev_refreshing = map.get(pid).is_some_and(|e| e.models_refreshing);
                    let prev_refresh_status =
                        map.get(pid).and_then(|e| e.last_refresh_status.clone());
                    let login_flow = flows.get(pid).cloned();
                    map.insert(
                        pid.clone(),
                        PlaneUpdateInfoDto {
                            plane_id: pid.clone(),
                            installed_version: prev_installed,
                            latest_version: prev_latest,
                            state: PlaneUpdateState::Checking,
                            can_self_update,
                            manual_command: None,
                            message: None,
                            checked_at_epoch_secs: prev_checked,
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: prev_refreshing,
                            last_refresh_status: prev_refresh_status,
                            login_flow,
                        },
                    );
                    changed = true;
                }
            }
            if changed {
                updater.emit_snapshot(&log);
            }
            if discovered.is_empty() {
                return;
            }

            let app_data_dir = updater
                .app_data_dir
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            let mut set = tokio::task::JoinSet::new();
            for (pid, exe) in discovered {
                let cfg = config.clone();
                let prev_disc = updater.discovery.get(&pid);
                let app_data_for_task = app_data_dir.clone();
                set.spawn(async move {
                    check_single_plane(&cfg, pid, exe, prev_disc, app_data_for_task.as_deref())
                        .await
                });
            }

            let mut results = Vec::new();
            while let Some(joined) = set.join_next().await {
                if let Ok(info) = joined {
                    results.push(info);
                }
            }

            {
                let mut map = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = updater
                    .login_flows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                for mut info in results {
                    if let Some(current) = map.get(&info.plane_id) {
                        if current.state == PlaneUpdateState::Updating {
                            continue;
                        }
                        if current.models_refreshing {
                            info.models_refreshing = true;
                            info.last_refresh_status = current.last_refresh_status.clone();
                        } else if current.last_refresh_status.is_some() {
                            info.last_refresh_status = current.last_refresh_status.clone();
                        }
                        if current.auth_state != PlaneAuthState::Unknown
                            || info.auth_state == PlaneAuthState::Unknown
                        {
                            let (account_label, models) = normalize_auth_fields(
                                current.auth_state,
                                current.account_label.clone(),
                                current.available_models.clone(),
                            );
                            info.auth_state = current.auth_state;
                            info.account_label = account_label;
                            info.available_models = models;
                            if matches!(
                                current.auth_state,
                                PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
                            ) {
                                info.slash_commands.clear();
                            } else if !current.slash_commands.is_empty() {
                                info.slash_commands = current.slash_commands.clone();
                            }
                        }
                    }
                    if let Some(disc) = updater.discovery.get(&info.plane_id) {
                        sync_discovery_into_entry(&mut info, &disc);
                    }
                    info.login_flow = flows.get(&info.plane_id).cloned();
                    map.insert(info.plane_id.clone(), info);
                }
            }
            updater.emit_snapshot(&log);
        });
    }
}

async fn check_single_plane(
    config: &PlaneUpdaterConfig,
    plane_id: PlaneId,
    exe: PathBuf,
    prev_discovery: Option<crate::plane_discovery::CachedDiscovery>,
    app_data_dir: Option<&Path>,
) -> PlaneUpdateInfoDto {
    let checked_at = now_epoch_secs();
    let can_self_update = match plane_id.as_str() {
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => config.is_gemini_npm_updatable(&exe),
        _ => true,
    };
    let version_args = config.version_args(&plane_id);
    let extra_env = PlaneUpdater::effective_extra_env(config, app_data_dir, &plane_id);
    let env_refs: Vec<(&str, &str)> = extra_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let cwd = std::env::temp_dir();

    // Never run `claude update` during checking — strictly `--version`.
    let installed_version =
        probe_installed_version(&exe, &version_args, &cwd, &env_refs, config.probe_timeout).await;

    let auth_state = prev_discovery
        .as_ref()
        .map(|d| d.auth_state)
        .unwrap_or(PlaneAuthState::Unknown);
    let account_label = prev_discovery
        .as_ref()
        .and_then(|d| d.account_label.clone());
    let last_refresh_status = prev_discovery
        .as_ref()
        .and_then(|d| d.last_refresh_status.clone());
    let slash_commands = prev_discovery
        .as_ref()
        .map(|d| d.slash_commands.clone())
        .unwrap_or_default();
    let available_models: Vec<PlaneModelOptionDto> =
        prev_discovery.map(|d| d.models).unwrap_or_default();

    let Some(installed) = installed_version.clone() else {
        return PlaneUpdateInfoDto {
            plane_id,
            installed_version: None,
            latest_version: None,
            state: PlaneUpdateState::Unknown,
            can_self_update,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(checked_at),
            auth_state,
            available_models,
            slash_commands,
            account_label,
            models_refreshing: false,
            last_refresh_status,
            login_flow: None,
        };
    };

    let Some(url) = config.metadata_url(&plane_id) else {
        return PlaneUpdateInfoDto {
            plane_id,
            installed_version: Some(installed),
            latest_version: None,
            state: PlaneUpdateState::Unknown,
            can_self_update,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(checked_at),
            auth_state,
            available_models,
            slash_commands,
            account_label,
            models_refreshing: false,
            last_refresh_status,
            login_flow: None,
        };
    };

    let body = match skarn_ai::fetch_bounded_metadata_text(
        &url,
        config.metadata_timeout,
        MAX_METADATA_BYTES,
        config.allow_loopback_http,
    )
    .await
    {
        Ok(text) => text,
        Err(_) => {
            // Fail quietly when offline, rate-limited, or timed out (no toast spam).
            return PlaneUpdateInfoDto {
                plane_id,
                installed_version: Some(installed),
                latest_version: None,
                state: PlaneUpdateState::Unknown,
                can_self_update,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(checked_at),
                auth_state,
                available_models,
                slash_commands,
                account_label,
                models_refreshing: false,
                last_refresh_status,
                login_flow: None,
            };
        }
    };

    let Some(latest) = parse_metadata_response(&plane_id, &body) else {
        return PlaneUpdateInfoDto {
            plane_id,
            installed_version: Some(installed),
            latest_version: None,
            state: PlaneUpdateState::Unknown,
            can_self_update,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(checked_at),
            auth_state,
            available_models,
            slash_commands,
            account_label,
            models_refreshing: false,
            last_refresh_status,
            login_flow: None,
        };
    };

    if is_newer_version(&installed, &latest) {
        if !can_self_update && plane_id.as_str() == skarn_protocol::GEMINI_CLI_ACP_PLANE_ID {
            PlaneUpdateInfoDto {
                plane_id,
                installed_version: Some(installed),
                latest_version: Some(latest),
                state: PlaneUpdateState::ManualRequired,
                can_self_update: false,
                manual_command: Some(GEMINI_MANUAL_UPDATE_CMD.to_owned()),
                message: Some("Update via npm or your package manager".to_owned()),
                checked_at_epoch_secs: Some(checked_at),
                auth_state,
                available_models,
                slash_commands,
                account_label,
                models_refreshing: false,
                last_refresh_status,
                login_flow: None,
            }
        } else {
            PlaneUpdateInfoDto {
                plane_id,
                installed_version: Some(installed),
                latest_version: Some(latest),
                state: PlaneUpdateState::UpdateAvailable,
                can_self_update,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(checked_at),
                auth_state,
                available_models,
                slash_commands,
                account_label,
                models_refreshing: false,
                last_refresh_status,
                login_flow: None,
            }
        }
    } else {
        PlaneUpdateInfoDto {
            plane_id,
            installed_version: Some(installed),
            latest_version: Some(latest),
            state: PlaneUpdateState::UpToDate,
            can_self_update,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(checked_at),
            auth_state,
            available_models,
            slash_commands,
            account_label,
            models_refreshing: false,
            last_refresh_status,
            login_flow: None,
        }
    }
}
