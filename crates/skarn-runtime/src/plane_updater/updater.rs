use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use skarn_protocol::{
    FrontendEvent, PlaneAuthState, PlaneId, PlaneLoginFlowState, PlaneUpdateInfoDto,
    PlaneUpdateState,
};

use crate::state::EventLog;

use super::config::PlaneUpdaterConfig;
use super::discovery_sync::{
    normalize_auth_fields, resolve_agy_acp_probe_result, sync_discovery_into_entry,
};

/// Manages non-blocking version checks and explicit one-click updates for
/// installed external coding plane CLIs.
///
/// Lock ordering invariant: always acquire `updates` before `login_flows`,
/// and `login_flows` before `discovery`.
pub struct PlaneUpdater {
    pub(super) config: Mutex<PlaneUpdaterConfig>,
    pub(super) updates: Mutex<BTreeMap<PlaneId, PlaneUpdateInfoDto>>,
    pub(super) login_flows: Mutex<BTreeMap<PlaneId, PlaneLoginFlowState>>,
    pub(super) discovery: Arc<crate::plane_discovery::PlaneDiscoveryCache>,
    pub(super) app_data_dir: Mutex<Option<PathBuf>>,
    pub(super) workspace_root: Mutex<Option<PathBuf>>,
    event_log: Mutex<Option<std::sync::Weak<EventLog>>>,
    pub(super) refreshing_planes: Arc<Mutex<std::collections::BTreeSet<PlaneId>>>,
    pub(super) check_in_flight: Arc<AtomicBool>,
}

impl Default for PlaneUpdater {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaneUpdater {
    pub fn new() -> Self {
        Self {
            config: Mutex::new(PlaneUpdaterConfig::default()),
            updates: Mutex::new(BTreeMap::new()),
            login_flows: Mutex::new(BTreeMap::new()),
            discovery: Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new()),
            app_data_dir: Mutex::new(None),
            workspace_root: Mutex::new(None),
            event_log: Mutex::new(None),
            refreshing_planes: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            check_in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Bind an `EventLog` so live `PlaneDiscoveryCache` slash-command updates
    /// emitted by active ACP sessions broadcast `PlaneUpdatesChanged` immediately.
    pub fn bind_event_log(self: &Arc<Self>, log: Arc<EventLog>) {
        *self.event_log.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::downgrade(&log));
        let weak_updater = Arc::downgrade(self);
        self.discovery
            .set_change_listener(Arc::new(move |_plane_id| {
                if let Some(updater) = weak_updater.upgrade() {
                    let maybe_log = updater
                        .event_log
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                        .and_then(std::sync::Weak::upgrade);
                    if let Some(log) = maybe_log {
                        updater.emit_snapshot(&log);
                    }
                }
            }));
    }

    /// Track the active workspace root so isolated ACP probes include
    /// repo-local `.agents/skills/*` slash commands when present.
    pub fn set_workspace_root(&self, root: Option<PathBuf>) {
        *self
            .workspace_root
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = root;
    }

    /// Update the live login flow state for `plane_id` and broadcast `PlaneUpdatesChanged`.
    pub fn set_login_flow(&self, log: &EventLog, plane_id: &PlaneId, flow: PlaneLoginFlowState) {
        {
            let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
            let mut flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
            flows.insert(plane_id.clone(), flow.clone());
            let entry = map
                .entry(plane_id.clone())
                .or_insert_with(|| PlaneUpdateInfoDto {
                    plane_id: plane_id.clone(),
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
                    login_flow: None,
                });
            entry.login_flow = Some(flow);
        }
        self.emit_snapshot(log);
    }

    /// Apply a fresh isolated `probe_antigravity_acp` outcome into discovery cache + DTO map
    /// (optionally transitioning `login_flow` atomically) and broadcast `PlaneUpdatesChanged`.
    pub fn apply_antigravity_probe_result(
        &self,
        log: &EventLog,
        plane_id: &PlaneId,
        result: crate::plane_discovery::AgyAcpProbeResult,
        next_login_flow: Option<PlaneLoginFlowState>,
    ) {
        let prev_disc = self.discovery.get(plane_id);
        let prev_models = prev_disc
            .as_ref()
            .map(|d| d.models.clone())
            .unwrap_or_default();
        let prev_slash_commands = prev_disc
            .as_ref()
            .map(|d| d.slash_commands.clone())
            .unwrap_or_default();
        let prev_account = prev_disc.and_then(|d| d.account_label);
        let incoming_slash_commands = match &result {
            crate::plane_discovery::AgyAcpProbeResult::Authenticated { slash_commands, .. } => {
                if slash_commands.is_empty() {
                    prev_slash_commands
                } else {
                    slash_commands.clone()
                }
            }
            crate::plane_discovery::AgyAcpProbeResult::AuthRequired { .. } => Vec::new(),
            _ => prev_slash_commands,
        };
        let (auth_state, account_label, models, refresh_status) =
            resolve_agy_acp_probe_result(result, prev_account, prev_models);
        let (account_label, models) = normalize_auth_fields(auth_state, account_label, models);
        let slash_commands = if matches!(
            auth_state,
            PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
        ) {
            Vec::new()
        } else {
            incoming_slash_commands
        };
        self.discovery.replace_with_slash_commands(
            plane_id,
            auth_state,
            account_label.clone(),
            models.clone(),
            slash_commands.clone(),
            refresh_status.clone(),
        );
        {
            let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
            let mut flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
            let login_flow = match next_login_flow {
                Some(flow) => {
                    flows.insert(plane_id.clone(), flow.clone());
                    Some(flow)
                }
                None => flows.get(plane_id).cloned(),
            };
            let entry = map
                .entry(plane_id.clone())
                .or_insert_with(|| PlaneUpdateInfoDto {
                    plane_id: plane_id.clone(),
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
                    login_flow: None,
                });
            entry.auth_state = auth_state;
            entry.account_label = account_label;
            entry.available_models = models;
            entry.slash_commands = slash_commands;
            entry.models_refreshing = false;
            entry.last_refresh_status = refresh_status;
            entry.login_flow = login_flow;
        }
        self.emit_snapshot(log);
    }

    /// Configure Skarn's platform app-data directory so every `agy` subprocess
    /// receives Skarn's isolated Antigravity profile environment.
    pub fn set_app_data_dir(&self, dir: PathBuf) {
        *self.app_data_dir.lock().unwrap_or_else(|p| p.into_inner()) = Some(dir);
    }

    /// Clear cached discovery and update state for `plane_id` (e.g. after uninstall).
    pub fn clear_plane_state(&self, plane_id: &PlaneId) {
        self.discovery.remove(plane_id);
        self.refreshing_planes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(plane_id);
        let mut updates = self.updates.lock().unwrap_or_else(|p| p.into_inner());
        let mut flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
        updates.remove(plane_id);
        flows.remove(plane_id);
    }

    pub(super) fn effective_extra_env(
        cfg: &PlaneUpdaterConfig,
        app_data_dir: Option<&Path>,
        plane_id: &PlaneId,
    ) -> Vec<(String, String)> {
        let overrides = cfg.extra_env(plane_id);
        if plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
            if let Some(root) = app_data_dir {
                let profile = crate::plane_discovery::antigravity_profile_paths(root);
                let _ = crate::plane_discovery::ensure_antigravity_profile_dirs(&profile);
                return crate::plane_discovery::merge_env_overrides(
                    crate::plane_discovery::antigravity_isolated_env(&profile),
                    &overrides,
                );
            }
        }
        overrides
    }

    /// Access the shared auth-state and live-model discovery cache.
    pub fn discovery_cache(&self) -> Arc<crate::plane_discovery::PlaneDiscoveryCache> {
        Arc::clone(&self.discovery)
    }

    /// Resolve the active auth state and live model list for `plane_id` from cache.
    pub fn cached_discovery(
        &self,
        plane_id: &PlaneId,
    ) -> Option<crate::plane_discovery::CachedDiscovery> {
        self.discovery.get(plane_id)
    }

    /// Resolve the active executable path for `plane_id` honoring user overrides,
    /// `PATH`, and user-local fallback directories.
    pub fn resolve_executable(&self, plane_id: &PlaneId) -> Option<PathBuf> {
        let cfg = self.config.lock().unwrap_or_else(|p| p.into_inner());
        cfg.resolve_executable(plane_id)
    }

    /// Replace updater config (intended for offline E2E tests).
    pub fn set_config(&self, config: PlaneUpdaterConfig) {
        *self.config.lock().unwrap_or_else(|p| p.into_inner()) = config;
    }

    /// Update persisted per-plane binary path overrides used for version and update checks.
    pub fn set_user_binary_overrides(&self, overrides: &skarn_settings::PlaneBinaryOverrides) {
        let mut cfg = self.config.lock().unwrap_or_else(|p| p.into_inner());
        cfg.user_overrides.clear();
        for (plane_id, raw) in [
            (PlaneId::antigravity_acp(), overrides.antigravity.as_deref()),
            (
                PlaneId::claude_agent_cli(),
                overrides.claude_agent.as_deref(),
            ),
            (PlaneId::codex_app_server(), overrides.codex.as_deref()),
            (PlaneId::gemini_cli_acp(), overrides.gemini_cli.as_deref()),
        ] {
            if let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) {
                cfg.user_overrides.insert(plane_id, trimmed.to_owned());
            }
        }
    }

    /// Return the current cached update map reconciled with `PlaneDiscoveryCache`
    /// without touching the network or disk.
    pub fn snapshot(&self) -> BTreeMap<PlaneId, PlaneUpdateInfoDto> {
        let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
        for (pid, entry) in map.iter_mut() {
            if let Some(disc) = self.discovery.get(pid) {
                sync_discovery_into_entry(entry, &disc);
            }
        }
        map.clone()
    }

    /// Return the current cached update entry for `plane_id`, reconciled with `PlaneDiscoveryCache`.
    pub fn update_for(&self, plane_id: &PlaneId) -> Option<PlaneUpdateInfoDto> {
        let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.get_mut(plane_id)?;
        if let Some(disc) = self.discovery.get(plane_id) {
            sync_discovery_into_entry(entry, &disc);
        }
        Some(entry.clone())
    }

    pub(super) fn emit_snapshot(&self, log: &EventLog) {
        let updates = self.snapshot();
        log.record(FrontendEvent::PlaneUpdatesChanged { updates }, None);
    }
}
