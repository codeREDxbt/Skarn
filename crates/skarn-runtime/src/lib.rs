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

pub mod acp_plane;
pub mod adapter;
pub mod agents_preferences;
pub mod agents_preview;
pub mod async_rt;
pub mod cli_plane;
pub mod cli_process;
pub mod codex_plane;
pub mod crash_log;
pub mod events;
pub mod explorer;
pub mod hot_exit;
pub mod lsp_bridge;
pub mod mentions;
pub mod plane;
pub mod plane_updater;
pub mod plane_usage;
pub mod security;
pub mod sessions;
pub mod state;
pub mod terminal;
pub mod workflow_broker;
pub mod workflow_command;
pub mod workflows_host;
pub mod workflows_process;
pub mod workspace;

pub use acp_plane::{AcpPlane, AcpPlaneSpec};
pub use cli_plane::{ExternalCliPlane, ExternalCliSpec};
pub use codex_plane::{CodexAppServerPlane, CodexAppServerSpec};
pub use events::{replay_after, AgentsProjection, RuntimeEvent, SubmitUserQuestionAnswer};
pub use plane::{
    plane_setup_commands, ExecutionPlane, NativeSkarnPlane, PlaneApprovalRequest,
    PlaneCancelRequest, PlaneRegistry, PlaneResolution, PlaneSetupCommands, PlaneTurnRequest,
};
pub use plane_updater::{
    extract_semver_string, is_newer_version, is_npm_managed_gemini_binary,
    parse_github_release_version, parse_npm_registry_version, parse_plain_text_version,
    parse_semver_triple, PlaneCliOverride, PlaneUpdater, PlaneUpdaterConfig,
};
pub use sessions::QueuedSteeringNote;
pub use state::{
    default_reveal_in_file_explorer, validate_provider_base_url, AppSurface, CloseChoice,
    CloseOutcome, EventLog, HostPlatformServices, NoopHostPlatformServices, SkarnRuntime,
};

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub static API_KEY_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
