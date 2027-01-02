use skarn_protocol::{
    BootstrapState, FileTreeDto, LayoutConstraintsDto, WorkspaceId, PROTOCOL_VERSION,
};

use super::workflow_history::persisted_workflow_runs;
use super::{workspace_id_for, SkarnRuntime};
use crate::workspace::Workspace;

impl SkarnRuntime {
    pub fn bootstrap(&self) -> BootstrapState {
        // Read active worktree git status before locking `self.workspace` so
        // bootstrap never nests `self.workspace` and `self.sessions.inner`.
        // Workspace bootstrap is strictly local-only (git2 open/status); remote
        // fetch/pull/push run only via `run_git_network` outside this lock.
        let worktree_git = self
            .sessions
            .active_worktree_root()
            .and_then(|wt_root| Workspace::open(wt_root).ok())
            .and_then(|wt_ws| wt_ws.git_status().ok());
        let workspace = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (workspace_dto, buffers, active_buffer_id, file_tree, git) = match workspace.as_ref() {
            Some(open) => {
                let buffers = open.buffers();
                // The workspace owns the active tab: it follows explicit
                // switches and the nearest-neighbour rule on close. The
                // state-level preference is a second source for paths that
                // set it directly, and path order is the last resort.
                let preferred = self
                    .active_buffer
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                let active = open
                    .active_buffer_id()
                    .filter(|id| buffers.iter().any(|buffer| &buffer.buffer_id == id))
                    .or_else(|| {
                        preferred.filter(|id| buffers.iter().any(|buffer| &buffer.buffer_id == id))
                    })
                    .or_else(|| buffers.first().map(|buffer| buffer.buffer_id.clone()));
                let tree = open.tree().unwrap_or(FileTreeDto { root: None });
                let git = worktree_git.or_else(|| open.git_status().ok()).unwrap_or(
                    skarn_protocol::GitStatusDto {
                        branch: None,
                        changed_paths: Vec::new(),
                        staged_paths: Vec::new(),
                        // A failed status read has no per-slot source either; the
                        // additive P2 field stays empty (readers fall back to the
                        // legacy paths, which are empty too).
                        files: Vec::new(),
                        conflicts: Vec::new(),
                    },
                );
                (
                    skarn_protocol::WorkspaceDto {
                        id: workspace_id_for(open.root()),
                        core_instance_id: self.log.core_instance_id(),
                        root: Some(skarn_fs::display_path(open.root())),
                        display_name: open.display_name(),
                    },
                    buffers,
                    active,
                    tree,
                    git,
                )
            }
            None => (
                skarn_protocol::WorkspaceDto {
                    id: WorkspaceId::new("no-workspace").expect("valid id"),
                    core_instance_id: self.log.core_instance_id(),
                    root: None,
                    display_name: "No workspace open".into(),
                },
                Vec::new(),
                None,
                FileTreeDto { root: None },
                skarn_protocol::GitStatusDto {
                    branch: None,
                    changed_paths: Vec::new(),
                    staged_paths: Vec::new(),
                    files: Vec::new(),
                    conflicts: Vec::new(),
                },
            ),
        };
        drop(workspace);
        let workflows = self
            .workspace_root_path()
            .map(|root| persisted_workflow_runs(&root))
            .unwrap_or_default();
        // P1: the live bridge store, never a hard-coded empty vector.
        let (diagnostics, lsp_servers) = self.lsp_snapshot();
        let agent_sessions = self.sessions.agent_sessions();
        let active_project_path = workspace_dto.root.clone();
        let app_data_dir = self.hot_exit_app_data_dir();
        let available_skills = crate::mentions::discover_skills(
            active_project_path.as_deref().map(std::path::Path::new),
            Some(&app_data_dir),
        );
        BootstrapState {
            workflows,
            agent_sessions,
            protocol_version: PROTOCOL_VERSION,
            core_instance_id: self.log.core_instance_id(),
            snapshot_sequence: self.log.snapshot_sequence(),
            workspace: workspace_dto,
            buffers,
            active_buffer_id,
            file_tree,
            models: self.sessions.models_dto(),
            discovered_models: self.sessions.discovered_models_dto(),
            active_provider_id: Some(self.sessions.active_provider_id()),
            active_model_id: self.sessions.active_model_id(),
            connection: self.sessions.connection(),
            chat: self.sessions.chat_state(),
            settings: self
                .settings
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone(),
            // Ã‚Â§1.1: the Z1 stub values (280/220, agent dock open) were
            // diagnostic placeholders Ã¢â‚¬â€  the layout now comes from the
            // persisted settings (Ã‚Â§4).
            layout: self.layout.lock().expect("layout lock").clone(),
            // Ã‚Â§5.1: the bounds ride the bootstrap so no bound is ever a JS
            // literal.
            layout_constraints: LayoutConstraintsDto::from_constants(),
            git,
            diagnostics,
            lsp_servers,
            feature_flags: skarn_protocol::FeatureFlagsDto {
                agent: true,
                git: true,
                search: true,
                editor: true,
                later_slices: vec!["lsp-bridge".into(), "workspace-trust".into()],
            },
            scoped_grants: self.sessions.scoped_grants_dto(),
            rules_in_effect: self.sessions.rules_in_effect_dto(),
            turn_checkpoints: self.sessions.turn_checkpoints_dto(),
            active_project_path,
            recent_projects: self
                .recent_projects
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            available_skills,
            startup_mode: self.startup_mode(),
            last_active_surface: self.last_active_surface(),
            keep_running_in_tray: self.keep_running_in_tray(),
            plane_usage: self.plane_usage_map(),
            plane_updates: self.plane_updates_map(),
            plane_installs: self.plane_installs_map(),
        }
    }

    pub fn agents_snapshot(&self) -> skarn_protocol::AgentsSnapshotDto {
        let workspace_id = self
            .current_workspace_id()
            .map(|id| id.as_str().to_owned())
            .unwrap_or_else(|| "no-workspace".into());
        self.log.agents_snapshot(&self.sessions, workspace_id)
    }
}
