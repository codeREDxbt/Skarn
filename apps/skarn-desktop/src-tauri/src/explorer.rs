//! Workspace-scoped native Explorer Tauri command wrappers.

use crate::state::DesktopState;
use skarn_runtime::explorer::{basename, create_entry, delete_entry, rename_entry};

async fn offload(
    action: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(action)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn explorer_create_entry(
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopState>,
    workspace_id: String,
    parent_path: String,
    name: String,
    kind: String,
) -> Result<(), String> {
    basename(&name)?;
    if !matches!(kind.as_str(), "file" | "directory") {
        return Err("Unknown entry kind.".into());
    }
    let state = state.inner().clone();
    offload(move || {
        state.explorer_with_workspace(&workspace_id, |workspace| {
            create_entry(workspace, &parent_path, &name, &kind)
        })?;
        state.explorer_publish(&app, &workspace_id, Vec::new());
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn explorer_rename_entry(
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopState>,
    workspace_id: String,
    path: String,
    new_name: String,
) -> Result<(), String> {
    basename(&new_name)?;
    let state = state.inner().clone();
    offload(move || {
        let closed = state.explorer_with_workspace(&workspace_id, |workspace| {
            rename_entry(workspace, &path, &new_name)
        })?;
        state.explorer_publish(&app, &workspace_id, closed);
        Ok(())
    })
    .await
}

/// Invoke only after the frontend confirms a permanent recursive deletion.
#[tauri::command]
pub async fn explorer_delete_entry(
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopState>,
    workspace_id: String,
    path: String,
) -> Result<(), String> {
    let state = state.inner().clone();
    offload(move || {
        let closed = state
            .explorer_with_workspace(&workspace_id, |workspace| delete_entry(workspace, &path))?;
        state.explorer_publish(&app, &workspace_id, closed);
        Ok(())
    })
    .await
}
