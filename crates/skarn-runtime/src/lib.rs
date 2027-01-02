//! Shell-agnostic runtime crate for Skarn IDE.
//!
//! Owns session lifecycle (`SessionEngine`), materialized agent projections
//! (`AgentsProjection`), monotonic event log + broadcast stream (`EventLog` /
//! `RuntimeEvent`), workspace git/file/LSP/terminal/workflow orchestration,
//! settings/preferences persistence, and `SkarnRuntime`.
//!
//! This crate has zero dependency on `tauri`, `wry`, `tao`, or any UI toolkit;
//! shell-specific capabilities ride [`HostPlatformServices`] and subscribers
//! observe [`SkarnRuntime::subscribe`].

mod acp_plane;
mod adapter;
pub mod agents_preferences;
#[cfg(test)]
mod agents_preview;
pub mod async_rt;
mod cli_plane;
pub mod cli_process;
mod codex_plane;
pub mod crash_log;
pub mod events;
#[cfg(test)]
mod explorer;
mod hot_exit;
mod lsp_bridge;
mod mentions;
pub mod plane;
mod plane_discovery;
mod plane_installer;
mod plane_updater;
pub mod plane_usage;
#[cfg(test)]
mod security;
pub mod sessions;
mod state;
mod terminal;
mod workflow_broker;
mod workflow_command;
mod workflows_host;
mod workflows_process;
mod workspace;

pub use acp_plane::{AcpPlane, AcpPlaneSpec};
pub use cli_plane::{ExternalCliPlane, ExternalCliSpec};
pub use codex_plane::{CodexAppServerPlane, CodexAppServerSpec};
pub use events::{AgentsProjection, RuntimeEvent, SubmitUserQuestionAnswer};
pub use plane::{
    plane_setup_commands, ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest,
    PlaneSetupCommands, PlaneTurnRequest,
};
pub use plane_discovery::{evergreen_plane_model_aliases, humanize_model_slug};
pub use plane_installer::{managed_plane_display_name, plan_plane_uninstall};
pub use plane_updater::{parse_semver_triple, PlaneCliOverride, PlaneUpdater, PlaneUpdaterConfig};
pub use state::{AppSurface, SkarnRuntime};

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub static API_KEY_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
