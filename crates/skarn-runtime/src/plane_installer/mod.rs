//! Explicit user-triggered one-click installer and login command builder for
//! external coding plane CLIs (`Antigravity`, `Claude Agent`, `Codex`,
//! `Gemini CLI`).
//!
//! Security and privacy invariants:
//! - Strictly rejects installs and login actions when `local_only` is enabled.
//! - Never runs silently in the background or on startup — only on explicit
//!   user click (`InstallPlaneCli` / `LoginPlaneCli`).
//! - Supports user-selectable custom install roots (e.g. `X:\skarn-tools`)
//!   without modifying global system `PATH`.
//! - On relocation from a default vendor path into a custom `target_dir`,
//!   removes the leftover default copy ONLY if it did not exist prior to the
//!   install that just created it.
//! - Enforces a bounded wall-clock timeout (180s) and `ManagedChild`
//!   process-tree teardown via `run_bounded_cli_probe`.

mod installer;
mod login;
mod login_task;
mod paths;
mod plan;
mod uninstall;

#[cfg(test)]
mod tests;

pub use installer::PlaneInstaller;
pub use login::{
    extract_oauth_url_from_line, line_hints_oauth_prompt, PlaneLoginController, PlaneLoginGuard,
    PlaneLoginTimeouts, LOGIN_IDLE_TIMEOUT, LOGIN_URL_TIMEOUT, LOGIN_VERIFY_TIMEOUT,
};
pub use paths::{
    bin_name_for_plane, build_plane_login_command, build_plane_login_command_for_profile,
    build_plane_login_fallback_command, build_plane_login_fallback_command_for_profile,
    default_tools_dir, detect_npm_prefix_root, format_login_command_posix,
    format_login_command_powershell, is_inside_custom_install_root, managed_plane_display_name,
    npm_package_for_plane, npm_prefix_candidate_paths, plane_install_subdir,
    relocate_binary_atomic, relocated_binary_path, resolve_npm_prefix_executable,
    ANTIGRAVITY_INSTALL_PS1_URL, ANTIGRAVITY_INSTALL_SH_URL, CLAUDE_INSTALL_PS1_URL,
    CLAUDE_INSTALL_SH_URL, CLAUDE_NPM_PACKAGE, CODEX_NPM_PACKAGE, GEMINI_NPM_PACKAGE,
    INSTALL_COMMAND_TIMEOUT, MAX_INSTALL_OUTPUT_BYTES,
};
pub use plan::{build_install_plan, InstallPlan};
pub use uninstall::{plan_plane_uninstall, validate_safe_uninstall_dir, UninstallTarget};
