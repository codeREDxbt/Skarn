//! Atomic loading, saving, and legacy fallback for `settings.json`.

use std::path::{Path, PathBuf};

use skarn_core::SkarnError;

use super::paths::{
    legacy_settings_dir_if_active, settings_dir, write_atomic, CONFIG_DIR, SETTINGS_FILE_NAME,
};
use super::providers::{sanitize_last_execution_plane, sanitize_plane_install_root};
use super::{Settings, SCHEMA_VERSION};

// ---------------------------------------------------------------------------
// Persistence (ARCHITECTURE.md §10.7).
// ---------------------------------------------------------------------------

impl Settings {
    /// Load from `%APPDATA%\skarn\settings.json`, falling back read-only to
    /// the legacy directory when `%APPDATA%\skarn\settings.json` is absent.
    ///
    /// A missing file yields the defaults (first run). A `_v` mismatch wipes
    /// the file (see [`Settings::load_from`]) and returns the `Config` error
    /// the caller should toast.
    pub fn load() -> Result<Settings, SkarnError> {
        let new_path = settings_dir()?.join(SETTINGS_FILE_NAME);
        let old_path = legacy_settings_dir_if_active().map(|dir| dir.join(SETTINGS_FILE_NAME));
        load_from_with_legacy_fallback(&new_path, old_path.as_deref())
    }

    /// Load from an explicit path. Hermetic — this is the variant tests (and
    /// any sandboxed shell) use so they never touch the real `%APPDATA%`.
    pub fn load_from(path: &Path) -> Result<Settings, SkarnError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Settings::default());
            }
            Err(e) => return Err(SkarnError::Io(e)),
        };

        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| SkarnError::Config(format!("settings file is not valid JSON: {e}")))?;

        let version = value
            .get("_v")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if version != u64::from(SCHEMA_VERSION) {
            // ARCHITECTURE.md §8.1: "run a migration (or wipe with a toast)".
            // Atomically replace the unusable file with defaults (never delete
            // before write) so a failed rewrite cannot lose the file.
            let msg = match Settings::default().save_to(path) {
                Ok(()) => format!(
                    "settings schema version {version} is unsupported; settings were wiped and reset to defaults"
                ),
                Err(err) => format!(
                    "settings schema version {version} is unsupported; failed to rewrite defaults: {err}"
                ),
            };
            return Err(SkarnError::Config(msg));
        }

        let mut settings: Settings = serde_json::from_value(value).map_err(|e| {
            SkarnError::Config(format!("settings file does not match the schema: {e}"))
        })?;
        settings.sanitize_scoped_grants();
        settings.sanitize_trusted_workspaces();
        settings.plane_binaries.sanitize();
        settings.plane_install_root =
            sanitize_plane_install_root(settings.plane_install_root.as_deref());
        settings.last_execution_plane =
            sanitize_last_execution_plane(settings.last_execution_plane.as_deref());
        Ok(settings)
    }

    /// Enforce `GrantExceedsRiskCeiling` on persisted grants: strip any
    /// non-persistent (`AllowOnce`, `AllowSession`) or `High`/`Critical` allow
    /// entries loaded from disk.
    pub fn sanitize_scoped_grants(&mut self) {
        let filtered: Vec<skarn_decision::ScopedGrantEntry> =
            std::mem::take(&mut self.agent.scoped_grants)
                .into_iter()
                .filter(|entry| {
                    !(matches!(
                        entry.decision,
                        skarn_decision::GrantDecision::AllowOnce
                            | skarn_decision::GrantDecision::AllowSession
                    ) || matches!(entry.decision, skarn_decision::GrantDecision::AllowProject)
                        && entry.max_risk >= skarn_decision::RiskLevel::High)
                })
                .collect();
        self.agent.scoped_grants = skarn_decision::ScopedPolicyStore::load_persisted(filtered)
            .entries()
            .to_vec();
    }

    /// Load, falling back to defaults on any error while keeping the error
    /// for the caller to toast. The one-call version of
    /// `match Settings::load() { Ok(s) => (s, None), Err(e) => (Settings::default(), Some(e)) }`.
    pub fn load_or_default() -> (Settings, Option<SkarnError>) {
        match Settings::load() {
            Ok(settings) => (settings, None),
            Err(err) => (Settings::default(), Some(err)),
        }
    }

    /// Save to `%APPDATA%\skarn\settings.json` (atomic).
    pub fn save(&self) -> Result<(), SkarnError> {
        let path = settings_dir()?.join(SETTINGS_FILE_NAME);
        self.save_to(&path)
    }

    /// Save to an explicit path, atomically: create parent dirs if needed,
    /// write and sync a sibling temporary file, and atomically replace `path`.
    /// No temp file is left behind on failure.
    pub fn save_to(&self, path: &Path) -> Result<(), SkarnError> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| SkarnError::Config(format!("failed to serialize settings: {e}")))?;
        write_atomic(path, json.as_bytes())
    }

    /// `%APPDATA%\skarn\settings.json` (PLAN.md §7). Honors
    /// [`SETTINGS_DIR_ENV`] as an override. When neither is set this returns
    /// the relative fallback `skarn/settings.json` rather than panic;
    /// [`Settings::load`] / [`Settings::save`] route through
    /// [`settings_dir`] and error cleanly instead of ever writing there.
    pub fn default_path() -> PathBuf {
        match settings_dir() {
            Ok(dir) => dir.join(SETTINGS_FILE_NAME),
            Err(_) => PathBuf::from(CONFIG_DIR).join(SETTINGS_FILE_NAME),
        }
    }

    /// The directory holding `settings.json`:
    /// `$SKARN_SETTINGS_DIR` (or legacy fallback) if set, else `%APPDATA%\skarn`. Errors
    /// cleanly when APPDATA is not set and no override is configured.
    pub fn settings_dir() -> Result<PathBuf, SkarnError> {
        settings_dir()
    }
}

/// Read `path` without ever modifying or wiping it (used for read-only legacy fallback).
fn load_from_readonly(path: &Path) -> Result<Option<Settings>, SkarnError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(SkarnError::Io(e)),
    };
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| SkarnError::Config(format!("settings file is not valid JSON: {e}")))?;
    let version = value
        .get("_v")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if version != u64::from(SCHEMA_VERSION) {
        return Err(SkarnError::Config(format!(
            "settings schema version {version} is unsupported"
        )));
    }
    let mut settings: Settings = serde_json::from_value(value)
        .map_err(|e| SkarnError::Config(format!("settings file does not match the schema: {e}")))?;
    settings.sanitize_scoped_grants();
    settings.sanitize_trusted_workspaces();
    settings.plane_binaries.sanitize();
    settings.plane_install_root =
        sanitize_plane_install_root(settings.plane_install_root.as_deref());
    settings.last_execution_plane =
        sanitize_last_execution_plane(settings.last_execution_plane.as_deref());
    Ok(Some(settings))
}

/// Load settings from `new_path`, falling back read-only to `old_path` if `new_path` is absent.
pub fn load_from_with_legacy_fallback(
    new_path: &Path,
    old_path: Option<&Path>,
) -> Result<Settings, SkarnError> {
    match std::fs::read_to_string(new_path) {
        Ok(_) => return Settings::load_from(new_path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(SkarnError::Io(err)),
    }
    if let Some(legacy) = old_path {
        if let Some(settings) = load_from_readonly(legacy)? {
            return Ok(settings);
        }
    }
    Ok(Settings::default())
}
