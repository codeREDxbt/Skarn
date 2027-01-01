use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use skarn_protocol::{
    PlaneAuthState, PlaneId, PlaneModelOptionDto, PlaneUpdateInfoDto, PlaneUpdateState,
};

use crate::cli_process::run_bounded_cli_probe;
use crate::state::EventLog;

use super::discovery_sync::{normalize_auth_fields, resolve_agy_acp_probe_result};
use super::updater::PlaneUpdater;
use super::version::{extract_semver_string, is_newer_version};
use super::{managed_plane_ids, GEMINI_MANUAL_UPDATE_CMD, MAX_PROBE_STDOUT_BYTES};

impl PlaneUpdater {
    /// Re-discover installed external CLI planes and probe `<cli> --version`,
    /// local auth status (`agy login --status`, `claude auth status`, `codex login status`,
    /// Gemini local credential presence), and live models (`agy models`) off the UI thread.
    /// Zero outbound LLM inference requests (safe in `local_only` mode).
    pub fn probe_local_plane_versions(self: &Arc<Self>, log: Arc<EventLog>) {
        self.probe_planes_internal(log, None, true);
    }

    /// Re-query live auth status and models for a single plane (or all installed planes
    /// when `plane_id` is `None`) off the UI thread without stalling render.
    pub fn refresh_plane_models(self: &Arc<Self>, log: Arc<EventLog>, plane_id: Option<PlaneId>) {
        self.probe_planes_internal(log, plane_id, false);
    }

    fn probe_planes_internal(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        target_plane: Option<PlaneId>,
        probe_versions: bool,
    ) {
        // Deduplicate concurrent explicit refreshes for the same plane.
        let mut claimed_refresh = Vec::new();
        if let Some(ref pid) = target_plane {
            let mut active = self
                .refreshing_planes
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if !active.insert(pid.clone()) {
                return;
            }
            claimed_refresh.push(pid.clone());
        } else {
            let mut active = self
                .refreshing_planes
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            for pid in managed_plane_ids() {
                if active.insert(pid.clone()) {
                    claimed_refresh.push(pid);
                }
            }
            if claimed_refresh.is_empty() {
                return;
            }
        }

        // Immediately emit `models_refreshing = true` so Settings & Composer show
        // an active spinner and disable duplicate clicks while the probe runs.
        if !probe_versions {
            let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
            let flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
            for pid in &claimed_refresh {
                let flow = flows.get(pid).cloned();
                let entry = map
                    .entry(pid.clone())
                    .or_insert_with(|| PlaneUpdateInfoDto {
                        plane_id: pid.clone(),
                        installed_version: None,
                        latest_version: None,
                        state: PlaneUpdateState::Unknown,
                        can_self_update: true,
                        manual_command: None,
                        message: None,
                        checked_at_epoch_secs: None,
                        auth_state: PlaneAuthState::Unknown,
                        available_models: Vec::new(),
                        slash_commands: Vec::new(),
                        account_label: None,
                        models_refreshing: false,
                        last_refresh_status: None,
                        login_flow: flow,
                    });
                entry.models_refreshing = true;
                entry.last_refresh_status = Some("Refreshing…".to_owned());
            }
            drop(flows);
            drop(map);
            self.emit_snapshot(&log);
        }

        let updater = Arc::clone(self);
        let config = self
            .config
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let app_data_dir = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let workspace_root = self
            .workspace_root
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let refreshing_set = Arc::clone(&self.refreshing_planes);

        crate::async_rt::spawn(async move {
            struct RefreshClaimGuard {
                set: Arc<Mutex<std::collections::BTreeSet<PlaneId>>>,
                pids: Vec<PlaneId>,
            }
            impl Drop for RefreshClaimGuard {
                fn drop(&mut self) {
                    let mut guard = self.set.lock().unwrap_or_else(|p| p.into_inner());
                    for pid in &self.pids {
                        guard.remove(pid);
                    }
                }
            }
            let _refresh_guard = RefreshClaimGuard {
                set: refreshing_set,
                pids: claimed_refresh.clone(),
            };

            let discovery_cfg = config.clone();
            let filter_pid = target_plane.clone();
            let allowed_set: std::collections::BTreeSet<PlaneId> =
                claimed_refresh.iter().cloned().collect();
            let discovered: Vec<(PlaneId, PathBuf)> = tokio::task::spawn_blocking(move || {
                managed_plane_ids()
                    .into_iter()
                    .filter(|pid| {
                        filter_pid.as_ref().is_none_or(|t| t == pid) && allowed_set.contains(pid)
                    })
                    .filter_map(|pid| discovery_cfg.resolve_executable(&pid).map(|p| (pid, p)))
                    .collect()
            })
            .await
            .unwrap_or_default();

            let installed_set: std::collections::BTreeSet<PlaneId> =
                discovered.iter().map(|(pid, _)| pid.clone()).collect();

            if target_plane.is_none() {
                let mut keep_set = installed_set.clone();
                let updates_guard = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                for (pid, info) in updates_guard.iter() {
                    if info.state == PlaneUpdateState::Updating {
                        keep_set.insert(pid.clone());
                    }
                }
                drop(updates_guard);
                updater.discovery.clear_missing(&keep_set);
            }

            let mut set = tokio::task::JoinSet::new();
            for (pid, exe) in discovered {
                let cfg = config.clone();
                let app_data_for_task = app_data_dir.clone();
                let ws_root_for_task = workspace_root.clone();
                let prev_disc = updater.discovery.get(&pid);
                let prev_models = prev_disc
                    .as_ref()
                    .map(|d| d.models.clone())
                    .unwrap_or_default();
                let prev_slash_commands = prev_disc
                    .as_ref()
                    .map(|d| d.slash_commands.clone())
                    .unwrap_or_default();
                let prev_account = prev_disc.and_then(|d| d.account_label);
                set.spawn(async move {
                    let can_self_update = match pid.as_str() {
                        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
                            cfg.is_gemini_npm_updatable(&exe)
                        }
                        _ => true,
                    };
                    let version_args = cfg.version_args(&pid);
                    let extra_env =
                        Self::effective_extra_env(&cfg, app_data_for_task.as_deref(), &pid);
                    let env_refs: Vec<(&str, &str)> = extra_env
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    let cwd = std::env::temp_dir();
                    let installed = if probe_versions {
                        probe_installed_version(
                            &exe,
                            &version_args,
                            &cwd,
                            &env_refs,
                            cfg.probe_timeout,
                        )
                        .await
                    } else {
                        None
                    };
                    let mut agy_acp_handled = false;
                    let mut auth_state = PlaneAuthState::Unknown;
                    let mut account_label: Option<String> = None;
                    let mut models: Vec<PlaneModelOptionDto> = Vec::new();
                    let mut slash_commands: Vec<skarn_protocol::PlaneSlashCommand> =
                        prev_slash_commands.clone();
                    let mut refresh_status: Option<String> = None;

                    // Antigravity stores isolated `agy acp --login` tokens under
                    // `<root>/app-data`, which `agy login --status` and `agy models` do not read.
                    // Probe the unmodified `agy acp` server directly over stdio and never fall
                    // back to `agy login --status` when an isolated profile is active.
                    if pid.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                        if let Some(root) = app_data_for_task.as_deref() {
                            let profile = crate::plane_discovery::antigravity_profile_paths(root);
                            let _ =
                                crate::plane_discovery::ensure_antigravity_profile_dirs(&profile);
                            let profile_args =
                                crate::plane_discovery::antigravity_acp_profile_args(&profile);
                            let acp_timeout = cfg
                                .acp_probe_timeout
                                .unwrap_or(crate::plane_discovery::MODEL_DISCOVERY_TIMEOUT);
                            let res = crate::plane_discovery::probe_antigravity_acp_in_cwd(
                                &exe,
                                &profile_args,
                                &env_refs,
                                ws_root_for_task.as_deref(),
                                acp_timeout,
                            )
                            .await;
                            slash_commands = match &res {
                                crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                                    slash_commands: fresh,
                                    ..
                                } => {
                                    if fresh.is_empty() {
                                        prev_slash_commands.clone()
                                    } else {
                                        fresh.clone()
                                    }
                                }
                                crate::plane_discovery::AgyAcpProbeResult::AuthRequired {
                                    ..
                                } => Vec::new(),
                                _ => prev_slash_commands.clone(),
                            };
                            let (next_auth, next_account, next_models, next_status) =
                                resolve_agy_acp_probe_result(
                                    res,
                                    prev_account.clone(),
                                    prev_models.clone(),
                                );
                            agy_acp_handled = true;
                            auth_state = next_auth;
                            account_label = next_account;
                            models = next_models;
                            refresh_status = next_status;
                        }
                    }

                    if !agy_acp_handled {
                        let auth = crate::plane_discovery::probe_plane_auth_state_with_label(
                            &pid,
                            &exe,
                            &env_refs,
                            crate::plane_discovery::AUTH_PROBE_TIMEOUT,
                        )
                        .await;
                        auth_state = auth.state;
                        account_label = if auth_state == PlaneAuthState::Authenticated {
                            auth.account_label.or(prev_account)
                        } else if auth_state == PlaneAuthState::AuthRequired {
                            None
                        } else {
                            prev_account
                        };
                        let (next_models, next_status) = if auth_state
                            == PlaneAuthState::Authenticated
                        {
                            match crate::plane_discovery::probe_plane_models_detailed(
                                &pid,
                                &exe,
                                &env_refs,
                                crate::plane_discovery::MODEL_DISCOVERY_TIMEOUT,
                            )
                            .await
                            {
                                crate::plane_discovery::ModelProbeOutcome::Loaded(live) => {
                                    let status = if live.len() == 1 {
                                        "Loaded 1 model".to_owned()
                                    } else {
                                        format!("Loaded {} models", live.len())
                                    };
                                    (live, Some(status))
                                }
                                crate::plane_discovery::ModelProbeOutcome::TimedOut(timeout) => (
                                    prev_models,
                                    Some(format!(
                                        "Model refresh timed out after {}s",
                                        timeout.as_secs()
                                    )),
                                ),
                                crate::plane_discovery::ModelProbeOutcome::Failed(msg) => {
                                    (prev_models, Some(msg))
                                }
                                crate::plane_discovery::ModelProbeOutcome::Unsupported => {
                                    let resolved = if !prev_models.is_empty() {
                                        prev_models
                                    } else {
                                        crate::plane_discovery::evergreen_plane_model_aliases(&pid)
                                    };
                                    let status = if resolved.is_empty() {
                                        "Connected".to_owned()
                                    } else if resolved.len() == 1 {
                                        "Loaded 1 model".to_owned()
                                    } else {
                                        format!("Loaded {} models", resolved.len())
                                    };
                                    (resolved, Some(status))
                                }
                            }
                        } else if auth_state == PlaneAuthState::AuthRequired {
                            (
                                Vec::new(),
                                Some("Sign-in required — finish sign-in in Terminal".to_owned()),
                            )
                        } else {
                            (prev_models, Some("Auth check timed out".to_owned()))
                        };
                        models = next_models;
                        refresh_status = next_status;
                    }
                    (
                        pid,
                        installed,
                        can_self_update,
                        auth_state,
                        account_label,
                        models,
                        slash_commands,
                        refresh_status,
                    )
                });
            }

            let mut probed = Vec::new();
            while let Some(joined) = set.join_next().await {
                if let Ok(item) = joined {
                    probed.push(item);
                }
            }

            {
                let mut map = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = updater
                    .login_flows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                // Clear `models_refreshing` and stale discovery/auth state for any claimed plane that was uninstalled.
                for pid in &claimed_refresh {
                    if !installed_set.contains(pid) {
                        let is_updating = map
                            .get(pid)
                            .is_some_and(|e| e.state == PlaneUpdateState::Updating);
                        if !is_updating {
                            updater.discovery.remove(pid);
                        }
                        if let Some(entry) = map.get_mut(pid) {
                            entry.models_refreshing = false;
                            entry.last_refresh_status = Some("Not installed".to_owned());
                            if !is_updating {
                                entry.auth_state = PlaneAuthState::NotInstalled;
                                entry.account_label = None;
                                entry.available_models.clear();
                                entry.slash_commands.clear();
                                entry.installed_version = None;
                            }
                        }
                    }
                }
                if target_plane.is_none() {
                    let mut keep_set = installed_set.clone();
                    for (pid, info) in map.iter() {
                        if info.state == PlaneUpdateState::Updating {
                            keep_set.insert(pid.clone());
                        }
                    }
                    updater.discovery.clear_missing(&keep_set);
                    map.retain(|pid, _| keep_set.contains(pid));
                }
                for (
                    pid,
                    installed,
                    can_self_update,
                    auth_state,
                    account_label,
                    models,
                    slash_commands,
                    refresh_status,
                ) in probed
                {
                    let prev = map.get(&pid).cloned();
                    if prev
                        .as_ref()
                        .is_some_and(|p| p.state == PlaneUpdateState::Updating)
                    {
                        continue;
                    }
                    let (account_label, models) =
                        normalize_auth_fields(auth_state, account_label, models);
                    let slash_commands = if matches!(
                        auth_state,
                        PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
                    ) {
                        Vec::new()
                    } else if slash_commands.is_empty() {
                        prev.as_ref()
                            .map(|p| p.slash_commands.clone())
                            .unwrap_or_default()
                    } else {
                        slash_commands
                    };
                    updater.discovery.replace_with_slash_commands(
                        &pid,
                        auth_state,
                        account_label.clone(),
                        models.clone(),
                        slash_commands.clone(),
                        refresh_status.clone(),
                    );
                    let installed = installed
                        .or_else(|| prev.as_ref().and_then(|p| p.installed_version.clone()));
                    let latest = prev.as_ref().and_then(|p| p.latest_version.clone());
                    let checked_at = prev.as_ref().and_then(|p| p.checked_at_epoch_secs);
                    let (state, manual_command, message) =
                        match (installed.as_deref(), latest.as_deref()) {
                            (Some(cur), Some(lat)) if is_newer_version(cur, lat) => {
                                if !can_self_update
                                    && pid.as_str() == skarn_protocol::GEMINI_CLI_ACP_PLANE_ID
                                {
                                    (
                                        PlaneUpdateState::ManualRequired,
                                        Some(GEMINI_MANUAL_UPDATE_CMD.to_owned()),
                                        Some("Update via npm or your package manager".to_owned()),
                                    )
                                } else {
                                    (PlaneUpdateState::UpdateAvailable, None, None)
                                }
                            }
                            (Some(_), Some(_)) => (PlaneUpdateState::UpToDate, None, None),
                            _ => (PlaneUpdateState::Unknown, None, None),
                        };
                    let login_flow = flows.get(&pid).cloned();
                    map.insert(
                        pid.clone(),
                        PlaneUpdateInfoDto {
                            plane_id: pid,
                            installed_version: installed,
                            latest_version: latest,
                            state,
                            can_self_update,
                            manual_command,
                            message,
                            checked_at_epoch_secs: checked_at,
                            auth_state,
                            available_models: models,
                            slash_commands,
                            account_label,
                            models_refreshing: false,
                            last_refresh_status: refresh_status,
                            login_flow,
                        },
                    );
                }
            }
            updater.emit_snapshot(&log);
        });
    }
}

pub(super) async fn probe_installed_version(
    program: &Path,
    args: &[String],
    cwd: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Option<String> {
    let output = run_bounded_cli_probe(
        program,
        args,
        cwd,
        extra_env,
        timeout,
        MAX_PROBE_STDOUT_BYTES,
    )
    .await
    .ok()?;
    if output.timed_out || !output.success {
        return None;
    }
    extract_semver_string(&output.stdout).or_else(|| extract_semver_string(&output.stderr))
}
