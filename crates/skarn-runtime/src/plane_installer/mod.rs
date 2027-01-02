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
pub use login::PlaneLoginGuard;
#[cfg(test)]
pub(crate) use login::{
    extract_oauth_url_from_line, line_hints_oauth_prompt, PlaneLoginController, PlaneLoginTimeouts,
};
#[cfg(test)]
pub(crate) use paths::{
    build_plane_login_command, format_login_command_posix, format_login_command_powershell,
    relocate_binary_atomic, resolve_npm_prefix_executable, CLAUDE_NPM_PACKAGE, CODEX_NPM_PACKAGE,
};
pub use paths::{
    build_plane_login_command_for_profile, default_tools_dir, detect_npm_prefix_root,
    managed_plane_display_name, npm_package_for_plane, GEMINI_NPM_PACKAGE,
};
#[cfg(test)]
pub(crate) use plan::build_install_plan;
pub use uninstall::plan_plane_uninstall;
#[cfg(test)]
pub(crate) use uninstall::{validate_safe_uninstall_dir, UninstallTarget};
