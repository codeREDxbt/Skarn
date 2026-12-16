//! Process-authoritative agent preferences shared across surfaces/windows.
//! Permission grants deliberately do not belong in these persisted defaults.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentPreferences {
    pub revision: u64,
    pub temperature: f64,
    pub system_instructions: String,
    pub custom_model_id: String,
    pub selected_model: String,
    pub reasoning_effort: String,
}

impl Default for AgentPreferences {
    fn default() -> Self {
        Self {
            revision: 0,
            temperature: 0.7,
            system_instructions: String::new(),
            custom_model_id: String::new(),
            selected_model: String::new(),
            reasoning_effort: "standard".into(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPreferencesPatch {
    pub temperature: Option<f64>,
    pub system_instructions: Option<String>,
    pub custom_model_id: Option<String>,
    pub selected_model: Option<String>,
    pub reasoning_effort: Option<String>,
}

#[derive(Default)]
pub struct AgentPreferencesState(pub Mutex<Option<AgentPreferences>>);

impl AgentPreferencesState {
    pub fn default_reasoning_effort(&self) -> Option<String> {
        self.0
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|p| p.reasoning_effort.clone()))
    }

    /// Update the cached preferences if `selected_model` differs, returning
    /// the updated struct when a change occurred.
    pub fn sync_in_memory(&self, selected_model: Option<&str>) -> Option<AgentPreferences> {
        let mut guard = self.0.lock().ok()?;
        let desired = selected_model.unwrap_or_default().trim();
        let prefs = guard.as_mut()?;
        if prefs.selected_model.trim() == desired {
            return None;
        }
        prefs.selected_model = desired.to_owned();
        prefs.revision = prefs.revision.saturating_add(1);
        Some(prefs.clone())
    }

    pub fn get_or_load(
        &self,
        runtime: &crate::state::SkarnRuntime,
        prefs_path: &Path,
    ) -> Result<AgentPreferences, String> {
        let mut guard = self.0.lock().map_err(|error| error.to_string())?;
        if guard.is_none() {
            let mut preferences = load_from_path(prefs_path)?;
            reconcile_selected_model(runtime, prefs_path, &mut preferences)?;
            *guard = Some(preferences);
        }
        Ok(guard.as_ref().expect("preferences initialized").clone())
    }

    pub fn update_with_saver(
        &self,
        runtime: &crate::state::SkarnRuntime,
        prefs_path: &Path,
        patch: AgentPreferencesPatch,
        save_fn: impl FnOnce(&Path, &AgentPreferences) -> Result<(), String>,
    ) -> Result<AgentPreferences, String> {
        let mut guard = self.0.lock().map_err(|error| error.to_string())?;
        if guard.is_none() {
            *guard = Some(load_from_path(prefs_path)?);
        }
        let current = guard.as_ref().expect("preferences initialized").clone();
        let selects_model = patch.selected_model.is_some();
        let mut next = patched(&current, patch)?;

        let previous_active = if selects_model {
            let previous = runtime.sessions().active_model_id();
            let requested = next.selected_model.trim();
            let desired = (!requested.is_empty()).then_some(requested);
            let canonical = runtime
                .set_active_model_state(desired)
                .map_err(|error| error.message)?;
            next.selected_model = canonical.unwrap_or_default();
            Some(previous)
        } else {
            None
        };

        if let Err(error) = save_fn(prefs_path, &next) {
            if let Some(previous) = previous_active {
                // The preference write is the second half of one logical change.
                // Restore the previous live/persisted model so the next request
                // cannot observe a half-applied selection.
                if let Err(rollback) = runtime.set_active_model_state(previous.as_deref()) {
                    return Err(format!(
                        "{error}; the previous model could not be restored: {}",
                        rollback.message
                    ));
                }
            }
            return Err(error);
        }

        *guard = Some(next.clone());
        Ok(next)
    }
}

pub fn default_path() -> Result<PathBuf, String> {
    skarn_settings::Settings::settings_dir()
        .map(|directory| directory.join("agent-preferences.json"))
        .map_err(|error| error.to_string())
}

pub fn load_from_path(path: &Path) -> Result<AgentPreferences, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| format!("Could not read agent preferences: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(AgentPreferences::default())
        }
        Err(error) => Err(format!("Could not read agent preferences: {error}")),
    }
}

/// Persist preferences atomically through the shared `skarn-settings` atomic writer
/// (temp file in the same directory, flush/sync, replace-safe rename).
pub fn save_to_path(path: &Path, preferences: &AgentPreferences) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(preferences).map_err(|error| error.to_string())?;
    skarn_settings::write_atomic(path, &bytes)
        .map_err(|error| format!("Could not save agent preferences: {error}"))
}

/// Startup reconciliation between `agent-preferences.json` and legacy `settings.skarn.active_model`.
///
/// Precedence (idempotent, independent of frontend call order):
/// 1. Non-empty `agent-preferences.json` `selectedModel` wins and updates legacy `settings.skarn.active_model`
///    if they differ.
/// 2. Otherwise, non-empty legacy `settings.skarn.active_model` migrates into `agent-preferences.json`.
/// 3. If neither has a selection, returns `Ok(None)`.
pub fn reconcile_startup_at(
    settings_path: &Path,
    settings: &mut skarn_settings::Settings,
    preferences_path: &Path,
) -> Result<Option<String>, String> {
    let mut preferences = load_from_path(preferences_path)?;
    let pref_model = preferences.selected_model.trim().to_owned();
    let settings_model = settings
        .skarn
        .active_model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    if !pref_model.is_empty() {
        if settings_model.as_deref() != Some(pref_model.as_str()) {
            settings.skarn.active_model = Some(pref_model.clone());
            settings
                .save_to(settings_path)
                .map_err(|error| format!("Could not migrate active model to settings: {error}"))?;
        }
        return Ok(Some(pref_model));
    }

    if let Some(legacy) = settings_model {
        preferences.selected_model = legacy.clone();
        save_to_path(preferences_path, &preferences)?;
        return Ok(Some(legacy));
    }

    Ok(None)
}

/// Persist a backend-resolved active model change (such as initial catalog default
/// or case canonicalization) into `agent-preferences.json` without overwriting
/// unrelated fields.
pub fn sync_selected_model_to_path(
    preferences_path: &Path,
    selected_model: Option<&str>,
) -> Result<(), String> {
    let mut preferences = load_from_path(preferences_path)?;
    let desired = selected_model.unwrap_or_default().trim();
    if preferences.selected_model.trim() == desired {
        return Ok(());
    }
    preferences.selected_model = desired.to_owned();
    preferences.revision = preferences.revision.saturating_add(1);
    save_to_path(preferences_path, &preferences)
}

/// Repair a split model selection left by an older build or by two windows
/// racing before the synchronization existed.
pub fn reconcile_selected_model(
    runtime: &crate::state::SkarnRuntime,
    prefs_path: &Path,
    preferences: &mut AgentPreferences,
) -> Result<(), String> {
    let active = runtime.sessions().active_model_id();
    let requested = preferences.selected_model.trim().to_owned();

    if requested.is_empty() {
        if let Some(active) = active {
            preferences.selected_model = active;
            save_to_path(prefs_path, preferences)?;
        }
        return Ok(());
    }

    if active.as_deref() != Some(requested.as_str()) {
        let canonical = runtime
            .set_active_model(&requested)
            .map_err(|error| error.message)?;
        if preferences.selected_model != canonical {
            preferences.selected_model = canonical;
            save_to_path(prefs_path, preferences)?;
        }
    }
    Ok(())
}

pub fn patched(
    current: &AgentPreferences,
    patch: AgentPreferencesPatch,
) -> Result<AgentPreferences, String> {
    let mut next = current.clone();
    if let Some(value) = patch.temperature {
        if !value.is_finite() || !(0.0..=2.0).contains(&value) {
            return Err("Temperature must be between 0 and 2".into());
        }
        next.temperature = value;
    }
    if let Some(value) = patch.system_instructions {
        if value.len() > 65_536 {
            return Err("System instructions exceed 64 KiB".into());
        }
        next.system_instructions = value;
    }
    if let Some(value) = patch.custom_model_id {
        if value.len() > 512 {
            return Err("Custom model ID is too long".into());
        }
        next.custom_model_id = value;
    }
    if let Some(value) = patch.selected_model {
        if value.len() > 512 {
            return Err("Selected model ID is too long".into());
        }
        next.selected_model = value.trim().to_owned();
    }
    if let Some(value) = patch.reasoning_effort {
        let trimmed = value.trim().to_ascii_lowercase();
        if !matches!(
            trimmed.as_str(),
            "default"
                | "none"
                | "quick"
                | "standard"
                | "max"
                | "minimal"
                | "low"
                | "medium"
                | "high"
                | "xhigh"
                | "enabled"
                | "disabled"
        ) {
            return Err("Unknown reasoning effort".into());
        }
        next.reasoning_effort = trimmed;
    }
    next.revision = current
        .revision
        .checked_add(1)
        .ok_or_else(|| "Agent preferences revision overflow".to_owned())?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_patches_preserve_other_window_changes() {
        let first = patched(
            &AgentPreferences::default(),
            AgentPreferencesPatch {
                system_instructions: Some("Keep existing comments.".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let second = patched(
            &first,
            AgentPreferencesPatch {
                reasoning_effort: Some("max".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(second.system_instructions, "Keep existing comments.");
        assert_eq!(second.reasoning_effort, "max");
        assert_eq!(second.revision, 2);
    }

    #[test]
    fn invalid_patch_does_not_change_current_preferences() {
        let current = AgentPreferences::default();
        assert!(patched(
            &current,
            AgentPreferencesPatch {
                temperature: Some(f64::NAN),
                ..Default::default()
            }
        )
        .is_err());
        assert_eq!(current.revision, 0);
        assert_eq!(current.temperature, 0.7);
    }

    #[test]
    fn wire_uses_frontend_field_names_and_excludes_permission_grants() {
        let value = serde_json::to_value(AgentPreferences::default()).unwrap();
        assert_eq!(value["reasoningEffort"], "standard");
        assert!(value.get("permissionMode").is_none());
        assert!(
            serde_json::from_value::<AgentPreferencesPatch>(serde_json::json!({
                "permissionMode": "full"
            }))
            .is_err()
        );
    }

    #[test]
    fn repeated_preference_saves_succeed_and_failure_rolls_back_model() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let prefs_path = dir.path().join("agent-preferences.json");

        // Repeated atomic saves replace the existing file cleanly on Windows.
        for idx in 0..5 {
            let prefs = AgentPreferences {
                selected_model: format!("provider/model-{idx}"),
                revision: idx as u64,
                ..Default::default()
            };
            save_to_path(&prefs_path, &prefs).expect("repeated atomic preference save");
        }
        assert_eq!(
            load_from_path(&prefs_path)
                .expect("load saved prefs")
                .selected_model,
            "provider/model-4"
        );

        let runtime = crate::state::SkarnRuntime::from_settings_path(settings_path.clone());
        runtime
            .set_active_model("provider/initial-model")
            .expect("set initial model");
        let pref_state = AgentPreferencesState::default();

        let err = pref_state
            .update_with_saver(
                &runtime,
                &prefs_path,
                AgentPreferencesPatch {
                    selected_model: Some("provider/failed-model".into()),
                    ..Default::default()
                },
                |_path, _prefs| Err("simulated disk full".into()),
            )
            .expect_err("failed preference write must error");
        assert!(err.contains("simulated disk full"));
        assert_eq!(
            runtime.sessions().active_model_id().as_deref(),
            Some("provider/initial-model")
        );
        let persisted = skarn_settings::Settings::load_from(&settings_path).expect("settings load");
        assert_eq!(
            persisted.skarn.active_model.as_deref(),
            Some("provider/initial-model")
        );
    }

    #[test]
    fn startup_reconciliation_syncs_preferences_and_legacy_settings_idempotently() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let prefs_path = dir.path().join("agent-preferences.json");

        // Case 1: legacy settings.skarn.active_model migrates into agent-preferences.json.
        let mut legacy = skarn_settings::Settings::default();
        legacy.skarn.active_model = Some("legacy/active-model".into());
        legacy
            .save_to(&settings_path)
            .expect("save legacy settings");

        let reconciled =
            reconcile_startup_at(&settings_path, &mut legacy, &prefs_path).expect("reconcile 1");
        assert_eq!(reconciled.as_deref(), Some("legacy/active-model"));
        assert_eq!(
            load_from_path(&prefs_path).unwrap().selected_model,
            "legacy/active-model"
        );

        // Case 2: non-empty agent-preferences.json selectedModel overrides differing settings.json.
        save_to_path(
            &prefs_path,
            &AgentPreferences {
                selected_model: "prefs/authoritative-model".into(),
                ..Default::default()
            },
        )
        .expect("save prefs");
        let mut loaded = skarn_settings::Settings::load_from(&settings_path).unwrap();
        let reconciled_2 =
            reconcile_startup_at(&settings_path, &mut loaded, &prefs_path).expect("reconcile 2");
        assert_eq!(reconciled_2.as_deref(), Some("prefs/authoritative-model"));
        assert_eq!(
            skarn_settings::Settings::load_from(&settings_path)
                .unwrap()
                .skarn
                .active_model
                .as_deref(),
            Some("prefs/authoritative-model")
        );
    }
}
