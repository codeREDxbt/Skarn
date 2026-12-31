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
pub mod plane_discovery;
pub mod plane_installer;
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
pub use plane_discovery::{
    antigravity_acp_profile_args, antigravity_isolated_env, antigravity_profile_paths,
    antigravity_source_token_fingerprint, antigravity_source_token_path,
    antigravity_usage_home_env, antigravity_usage_home_stamp_path,
    antigravity_usage_home_token_path, classify_agy_auth_probe, classify_claude_auth_probe,
    classify_codex_auth_probe, clear_antigravity_usage_home, ensure_antigravity_profile_dirs,
    evergreen_plane_model_aliases, extract_acp_account_label, extract_agy_account_label,
    extract_claude_account_label, extract_codex_account_label, humanize_model_slug,
    parse_acp_available_models, parse_agy_models_output, parse_codex_models_response,
    probe_antigravity_acp, probe_gemini_local_auth_presence,
    probe_gemini_local_auth_presence_with_label, probe_plane_auth_state,
    probe_plane_auth_state_with_label, probe_plane_models, probe_plane_models_detailed,
    redact_emails, sanitize_account_label, sanitize_login_diagnostic, sanitize_probe_diagnostic,
    split_model_effort_slug, strip_ansi_codes, sync_antigravity_usage_home, truncate_utf8_chars,
    AgyAcpProbeResult, AntigravityProfilePaths, AuthProbeResult, CachedDiscovery,
    ModelProbeOutcome, PlaneDiscoveryCache, AGY_ACP_APP_DATA_SUBDIR,
    AGY_ACP_FORCE_FILE_STORAGE_ENV, AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV,
    AGY_CLI_DISABLE_AUTO_UPDATE_ENV, AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV, AGY_OAUTH_TOKEN_FILE,
    AGY_USAGE_HOME_SUBDIR, AGY_USAGE_SOURCE_STAMP_FILE, AUTH_PROBE_TIMEOUT, GEMINI_HOME_ENV,
    HOME_ENV, MODEL_DISCOVERY_TIMEOUT, USERPROFILE_ENV,
};
pub use plane_installer::{
    bin_name_for_plane, build_install_plan, build_plane_login_command,
    build_plane_login_fallback_command, default_tools_dir, detect_npm_prefix_root,
    is_inside_custom_install_root, managed_plane_display_name, npm_package_for_plane,
    npm_prefix_candidate_paths, plane_install_subdir, relocate_binary_atomic,
    relocated_binary_path, resolve_npm_prefix_executable, InstallPlan, PlaneInstaller,
};
pub use plane_installer::{
    build_plane_login_command_for_profile, build_plane_login_fallback_command_for_profile,
    extract_oauth_url_from_line, plan_plane_uninstall, validate_safe_uninstall_dir,
    PlaneLoginController, PlaneLoginGuard, PlaneLoginTimeouts, UninstallTarget,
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
