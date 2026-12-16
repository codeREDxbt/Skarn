//! Read-only, workspace-scoped previews for the detached Agents window.

use crate::state::DesktopState;
use skarn_runtime::agents_preview::{
    file_preview, git_preview, AgentsFilePreviewDto, AgentsGitDiffDto,
};

#[tauri::command]
pub async fn agents_read_file_preview(
    state: tauri::State<'_, DesktopState>,
    workspace_id: String,
    path: String,
) -> Result<AgentsFilePreviewDto, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.explorer_with_workspace(&workspace_id, |workspace| {
            file_preview(workspace, &workspace_id, &path)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn agents_read_git_diff(
    state: tauri::State<'_, DesktopState>,
    workspace_id: String,
    path: String,
    baseline: String,
) -> Result<AgentsGitDiffDto, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.explorer_with_workspace(&workspace_id, |workspace| {
            git_preview(workspace.root(), &workspace_id, &path, &baseline)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
