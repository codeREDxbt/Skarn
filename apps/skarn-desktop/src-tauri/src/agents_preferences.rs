//! Thin Tauri command adapter for process-authoritative agent preferences.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{Emitter, Manager};

pub use skarn_runtime::agents_preferences::{
    save_to_path, AgentPreferences, AgentPreferencesPatch,
};

#[derive(Default, Clone)]
pub struct AgentPreferencesState(Arc<skarn_runtime::agents_preferences::AgentPreferencesState>);

impl AgentPreferencesState {
    pub fn from_runtime(runtime: &skarn_runtime::SkarnRuntime) -> Self {
        Self(Arc::clone(runtime.agent_preferences()))
    }
}

fn authorize(window: &tauri::WebviewWindow) -> Result<(), String> {
    match window.label() {
        "main" | "agents" => Ok(()),
        _ => Err("Agent preferences are not available to this window".into()),
    }
}

fn path(_app: &tauri::AppHandle) -> Result<PathBuf, String> {
    skarn_runtime::agents_preferences::default_path()
}

#[tauri::command]
pub fn get_agent_preferences(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, AgentPreferencesState>,
) -> Result<AgentPreferences, String> {
    authorize(&window)?;
    let desktop = app.state::<crate::state::DesktopState>();
    let prefs_path = path(&app)?;
    state.0.get_or_load(desktop.runtime(), &prefs_path)
}

pub(crate) fn update_preferences_with_saver<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    desktop: &crate::state::DesktopState,
    state: &AgentPreferencesState,
    prefs_path: &Path,
    patch: AgentPreferencesPatch,
    save_fn: impl FnOnce(&Path, &AgentPreferences) -> Result<(), String>,
) -> Result<AgentPreferences, String> {
    desktop.bind_app(app);
    let next = state
        .0
        .update_with_saver(desktop.runtime(), prefs_path, patch, save_fn)?;
    // Preferences have their own revision domain, not the runtime replay sequence.
    let _ = app.emit("skarn://agent-preferences", &next);
    Ok(next)
}

#[tauri::command]
pub fn update_agent_preferences(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, AgentPreferencesState>,
    patch: AgentPreferencesPatch,
) -> Result<AgentPreferences, String> {
    authorize(&window)?;
    let prefs_path = path(&app)?;
    let desktop = app.state::<crate::state::DesktopState>();
    update_preferences_with_saver(&app, &desktop, &state, &prefs_path, patch, save_to_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_preference_saves_succeed_and_failure_rolls_back_model() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let prefs_path = dir.path().join("agent-preferences.json");

        let desktop = crate::state::DesktopState::from_settings_path(settings_path.clone());
        let app = tauri::test::mock_app();
        let handle = app.handle();
        desktop
            .set_active_model(handle, "provider/initial-model")
            .expect("set initial model");
        let pref_state = AgentPreferencesState::from_runtime(desktop.runtime());

        let err = update_preferences_with_saver(
            handle,
            &desktop,
            &pref_state,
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
            desktop.sessions().active_model_id().as_deref(),
            Some("provider/initial-model")
        );
        let persisted = skarn_settings::Settings::load_from(&settings_path).expect("settings load");
        assert_eq!(
            persisted.skarn.active_model.as_deref(),
            Some("provider/initial-model")
        );
    }
}
