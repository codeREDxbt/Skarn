use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::Duration;

use skarn_protocol::{PlaneAuthState, PlaneId, PlaneModelOptionDto, PlaneSlashCommand};

use super::auth::sanitize_account_label;

/// Optional callback notified (outside the cache mutex) whenever a plane's
/// advertised slash commands change via [`PlaneDiscoveryCache::set_slash_commands`].
pub type DiscoveryChangeListener = std::sync::Arc<dyn Fn(&PlaneId) + Send + Sync>;

/// Thread-safe, zero-I/O cache of probed auth state, account label, and live discovered models
/// shared between `PlaneUpdater`, `AcpPlane`, and `SkarnRuntime::available_planes`.
#[derive(Default)]
pub struct PlaneDiscoveryCache {
    entries: Mutex<BTreeMap<PlaneId, CachedDiscovery>>,
    change_listener: Mutex<Option<DiscoveryChangeListener>>,
}

#[derive(Clone, Debug, Default)]
pub struct CachedDiscovery {
    pub auth_state: PlaneAuthState,
    pub account_label: Option<String>,
    pub models: Vec<PlaneModelOptionDto>,
    pub slash_commands: Vec<PlaneSlashCommand>,
    pub last_refresh_status: Option<String>,
}

/// Outcome of a lightweight local auth status probe (strictly secret-free).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AuthProbeResult {
    pub state: PlaneAuthState,
    pub account_label: Option<String>,
}

/// Honest outcome of a bounded live model discovery query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelProbeOutcome {
    Loaded(Vec<PlaneModelOptionDto>),
    TimedOut(Duration),
    Failed(String),
    Unsupported,
}

/// Combined outcome of probing isolated Antigravity auth + live models via unmodified `agy acp`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AgyAcpProbeResult {
    Authenticated {
        account_label: Option<String>,
        models: Vec<PlaneModelOptionDto>,
        slash_commands: Vec<PlaneSlashCommand>,
    },
    AuthRequired {
        reason: Option<String>,
    },
    TimedOut(Duration),
    /// The executable did not speak ACP JSON-RPC or exited before answering.
    ProtocolUnavailable {
        reason: Option<String>,
    },
}

impl PlaneDiscoveryCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, plane_id: &PlaneId) -> Option<CachedDiscovery> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(plane_id)
            .cloned()
    }

    pub fn set_auth_state(&self, plane_id: &PlaneId, auth_state: PlaneAuthState) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(plane_id.clone()).or_default();
        entry.auth_state = auth_state;
        if matches!(
            auth_state,
            PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
        ) {
            entry.models.clear();
            entry.slash_commands.clear();
            entry.account_label = None;
        }
    }

    pub fn set_models(&self, plane_id: &PlaneId, models: Vec<PlaneModelOptionDto>) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(plane_id.clone()).or_default();
        if !models.is_empty() {
            entry.models = models;
        }
    }

    /// Register a listener invoked (outside the `entries` lock) whenever
    /// [`Self::set_slash_commands`] updates a plane's cached command list.
    pub fn set_change_listener(&self, listener: DiscoveryChangeListener) {
        *self
            .change_listener
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(listener);
    }

    /// Store a full replacement snapshot of advertised plane slash commands.
    /// Retains previously cached non-empty commands when an empty slice arrives
    /// (use `set_auth_state(AuthRequired | NotInstalled)` to clear on auth loss).
    pub fn set_slash_commands(&self, plane_id: &PlaneId, slash_commands: Vec<PlaneSlashCommand>) {
        if slash_commands.is_empty() {
            return;
        }
        let changed = {
            let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            let entry = map.entry(plane_id.clone()).or_default();
            if entry.slash_commands == slash_commands {
                false
            } else {
                entry.slash_commands = slash_commands;
                true
            }
        };
        if changed {
            let listener = self
                .change_listener
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(cb) = listener {
                cb(plane_id);
            }
        }
    }

    pub fn set_account_label(&self, plane_id: &PlaneId, account_label: Option<String>) {
        let cleaned = account_label.and_then(|s| sanitize_account_label(&s));
        if let Some(label) = cleaned {
            let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            let entry = map.entry(plane_id.clone()).or_default();
            if label != "Google OAuth (isolated)" || entry.account_label.is_none() {
                entry.account_label = Some(label);
            }
        }
    }

    pub fn replace(
        &self,
        plane_id: &PlaneId,
        auth_state: PlaneAuthState,
        account_label: Option<String>,
        models: Vec<PlaneModelOptionDto>,
        last_refresh_status: Option<String>,
    ) {
        self.replace_with_slash_commands(
            plane_id,
            auth_state,
            account_label,
            models,
            Vec::new(),
            last_refresh_status,
        );
    }

    pub fn replace_with_slash_commands(
        &self,
        plane_id: &PlaneId,
        auth_state: PlaneAuthState,
        account_label: Option<String>,
        models: Vec<PlaneModelOptionDto>,
        slash_commands: Vec<PlaneSlashCommand>,
        last_refresh_status: Option<String>,
    ) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let retained_cmds = if matches!(
            auth_state,
            PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
        ) {
            Vec::new()
        } else if !slash_commands.is_empty() {
            slash_commands
        } else {
            map.get(plane_id)
                .map(|prev| prev.slash_commands.clone())
                .unwrap_or_default()
        };
        map.insert(
            plane_id.clone(),
            CachedDiscovery {
                auth_state,
                account_label,
                models,
                slash_commands: retained_cmds,
                last_refresh_status,
            },
        );
    }

    pub fn remove(&self, plane_id: &PlaneId) {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(plane_id);
    }

    pub fn clear_missing(&self, installed: &BTreeSet<PlaneId>) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        map.retain(|pid, _| installed.contains(pid));
    }
}
