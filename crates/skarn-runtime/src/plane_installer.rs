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

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use skarn_protocol::{
    FrontendEvent, PlaneId, PlaneInstallState, PlaneLoginFlowState, ProtocolErrorDto,
};
use tokio::io::{AsyncWriteExt, BufReader};

use crate::cli_process::{
    agy_fallback_paths, find_executable, finish_stderr_drain, is_runnable_file, read_bounded_line,
    run_bounded_cli_probe, sanitize_diagnostic_text, terminate_pid_tree_sync,
    user_local_cli_fallback_paths, BoundedLine, ManagedChild, StderrRing,
};
use crate::state::EventLog;

/// Hard wall-clock timeout for explicit user-triggered CLI installs (3 min).
pub const INSTALL_COMMAND_TIMEOUT: Duration = Duration::from_secs(180);

/// Maximum stdout/stderr bytes captured from an install command (64 KiB).
pub const MAX_INSTALL_OUTPUT_BYTES: usize = 64 * 1024;

/// Maximum characters included in an expandable failure output snippet.
const MAX_OUTPUT_SNIPPET_CHARS: usize = 1200;

/// Official vendor installer URLs.
pub const ANTIGRAVITY_INSTALL_PS1_URL: &str = "https://antigravity.google/cli/install.ps1";
pub const ANTIGRAVITY_INSTALL_SH_URL: &str = "https://antigravity.google/cli/install.sh";
pub const CLAUDE_INSTALL_PS1_URL: &str = "https://claude.ai/install.ps1";
pub const CLAUDE_INSTALL_SH_URL: &str = "https://claude.ai/install.sh";

/// Canonical npm package names for npm-installable coding planes.
pub const CLAUDE_NPM_PACKAGE: &str = "@anthropic-ai/claude-code";
pub const CODEX_NPM_PACKAGE: &str = "@openai/codex";
pub const GEMINI_NPM_PACKAGE: &str = "@google/gemini-cli";

/// Default Skarn-managed tools root directory inside Skarn's platform data dir.
pub fn default_tools_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("tools")
}

/// Canonical binary basename for a managed external plane.
pub fn bin_name_for_plane(plane_id: &PlaneId) -> Option<&'static str> {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => Some("agy"),
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => Some("claude"),
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => Some("codex"),
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => Some("gemini"),
        _ => None,
    }
}

/// Canonical install subdirectory name under `target_root` for a managed plane.
pub fn plane_install_subdir(plane_id: &PlaneId, target_root: &Path) -> Option<PathBuf> {
    let sub = match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => "agy",
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => "claude",
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => "codex",
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => "gemini",
        _ => return None,
    };
    Some(target_root.join(sub))
}

/// Canonical npm package name for a managed plane (`None` for `agy`).
pub fn npm_package_for_plane(plane_id: &PlaneId) -> Option<&'static str> {
    match plane_id.as_str() {
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => Some(CLAUDE_NPM_PACKAGE),
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => Some(CODEX_NPM_PACKAGE),
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => Some(GEMINI_NPM_PACKAGE),
        _ => None,
    }
}

/// Human-readable display label for a managed external plane.
pub fn managed_plane_display_name(plane_id: &PlaneId) -> &'static str {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => "Antigravity",
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => "Claude Agent",
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => "Codex",
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => "Gemini CLI",
        _ => "External plane",
    }
}

/// Detect whether `exe` lives inside a local `npm install --prefix <prefix>` layout
/// for `package_name`, returning `<prefix>` so updates run strictly in place.
///
/// Recognizes both Windows (`<prefix>\node_modules\.bin\<cli>.cmd|.exe`) and
/// Unix (`<prefix>/node_modules/.bin/<cli>` or `<prefix>/bin/<cli>` with
/// `<prefix>/lib/node_modules/<pkg>/package.json`).
pub fn detect_npm_prefix_root(exe: &Path, package_name: &str) -> Option<PathBuf> {
    let mut candidates = vec![exe.to_path_buf()];
    if let Ok(canonical) = std::fs::canonicalize(exe) {
        if canonical != exe {
            candidates.push(canonical);
        }
    }

    let pkg_parts: Vec<&str> = package_name.split('/').collect();
    let has_pkg = |base: &Path| {
        let mut p = base.to_path_buf();
        for part in &pkg_parts {
            p.push(part);
        }
        p.push("package.json");
        p.is_file()
    };

    for candidate in candidates {
        // Walk ancestors up to 4 levels looking for `node_modules/.bin/<file>`.
        if let Some(parent) = candidate.parent() {
            let parent_name = parent
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if parent_name.eq_ignore_ascii_case(".bin") {
                if let Some(nm_dir) = parent.parent() {
                    if nm_dir
                        .file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case("node_modules"))
                        && has_pkg(nm_dir)
                    {
                        if let Some(prefix) = nm_dir.parent() {
                            return Some(prefix.to_path_buf());
                        }
                    }
                }
            }
            // Windows global/flat layout: `<prefix>\<cli>.cmd` + `<prefix>\node_modules\<pkg>\package.json`.
            if has_pkg(&parent.join("node_modules")) {
                return Some(parent.to_path_buf());
            }
            // Unix prefix layout: `<prefix>/bin/<cli>` + `<prefix>/lib/node_modules/<pkg>/package.json`.
            if parent_name.eq_ignore_ascii_case("bin") {
                if let Some(prefix) = parent.parent() {
                    if has_pkg(&prefix.join("lib").join("node_modules")) {
                        return Some(prefix.to_path_buf());
                    }
                }
            }
        }
    }
    None
}

/// Resolve the runnable CLI shim/executable inside an `npm install --prefix <prefix>` directory.
pub fn resolve_npm_prefix_executable(prefix: &Path, bin_name: &str) -> Option<PathBuf> {
    let candidates = npm_prefix_candidate_paths(prefix, bin_name);
    candidates.into_iter().find(|p| is_runnable_file(p))
}

/// Candidate executable/shim locations inside an `npm install --prefix <prefix>` directory
/// in preference order (native binary before batch shim on Windows).
pub fn npm_prefix_candidate_paths(prefix: &Path, bin_name: &str) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let bin_dir = prefix.join("node_modules").join(".bin");
        vec![
            bin_dir.join(format!("{bin_name}.exe")),
            bin_dir.join(format!("{bin_name}.cmd")),
            prefix.join(format!("{bin_name}.exe")),
            prefix.join(format!("{bin_name}.cmd")),
        ]
    }
    #[cfg(not(windows))]
    {
        let bin_dir = prefix.join("node_modules").join(".bin");
        vec![
            bin_dir.join(bin_name),
            prefix.join("bin").join(bin_name),
            prefix.join(bin_name),
        ]
    }
}

/// Target relocated executable path for a standalone binary (`agy` or fallback `claude`)
/// inside `target_root`.
pub fn relocated_binary_path(plane_id: &PlaneId, target_root: &Path) -> Option<PathBuf> {
    let subdir = plane_install_subdir(plane_id, target_root)?;
    let bin = bin_name_for_plane(plane_id)?;
    #[cfg(windows)]
    {
        Some(subdir.join(format!("{bin}.exe")))
    }
    #[cfg(not(windows))]
    {
        Some(subdir.join(bin))
    }
}

/// Return `true` when `exe` resides inside a custom `install_root` subdirectory for `plane_id`.
pub fn is_inside_custom_install_root(
    exe: &Path,
    install_root: Option<&Path>,
    plane_id: &PlaneId,
) -> bool {
    let Some(root) = install_root else {
        return false;
    };
    let Some(subdir) = plane_install_subdir(plane_id, root) else {
        return false;
    };
    let exe_norm = skarn_fs::strip_verbatim_path(exe)
        .to_string_lossy()
        .replace('\\', "/");
    let sub_norm = skarn_fs::strip_verbatim_path(&subdir)
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned();
    #[cfg(windows)]
    {
        exe_norm
            .to_ascii_lowercase()
            .starts_with(&format!("{}/", sub_norm.to_ascii_lowercase()))
    }
    #[cfg(not(windows))]
    {
        exe_norm.starts_with(&format!("{sub_norm}/"))
    }
}

/// Atomically move or copy a downloaded standalone binary from `src` to `dest`.
///
/// Uses same-volume `rename` when possible; across volumes (e.g. `C:` -> `X:`)
/// writes to a sibling temp file, syncs, atomically renames into `dest`, and
/// deletes `src` only when `remove_src` is `true`.
pub fn relocate_binary_atomic(src: &Path, dest: &Path, remove_src: bool) -> std::io::Result<()> {
    let parent = dest.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "destination path has no parent directory",
        )
    })?;
    std::fs::create_dir_all(parent)?;

    if remove_src && std::fs::rename(src, dest).is_ok() {
        ensure_executable_mode(dest);
        return Ok(());
    }

    let tmp_name = format!(
        ".{}.skarn-tmp-{}",
        dest.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("binary"),
        std::process::id()
    );
    let tmp_path = parent.join(tmp_name);
    let copy_res = (|| -> std::io::Result<()> {
        let mut reader = std::fs::File::open(src)?;
        let mut writer = std::fs::File::create(&tmp_path)?;
        std::io::copy(&mut reader, &mut writer)?;
        writer.sync_all()?;
        drop(writer);
        ensure_executable_mode(&tmp_path);
        std::fs::rename(&tmp_path, dest)?;
        Ok(())
    })();
    if let Err(err) = copy_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if remove_src {
        let _ = std::fs::remove_file(src);
    }
    Ok(())
}

#[cfg(unix)]
fn ensure_executable_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o755);
        let _ = std::fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn ensure_executable_mode(_path: &Path) {}

/// Quote a binary path and build the interactive login command string to run
/// inside Skarn's unified right-hand Terminal pane.
///
/// For Antigravity, when `agy_profile` is supplied, injects Skarn's isolated
/// file-storage environment (`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`,
/// `AGY_ACP_FORCE_FILE_TOKEN_STORAGE=1`, `AGY_ACP_FORCE_FILE_STORAGE=1`,
/// `GEMINI_HOME=<profile_gemini_home>`) and runs
/// `agy acp --gemini-dir <profile_root> --app-data-dir app-data --login` so signing in
/// or switching accounts never touches Antigravity Desktop's shared keyring session.
pub fn build_plane_login_command(plane_id: &PlaneId, resolved_exe: &Path) -> Option<String> {
    build_plane_login_command_for_profile(plane_id, resolved_exe, None)
}

/// Profile-aware interactive login command builder for the host OS shell.
pub fn build_plane_login_command_for_profile(
    plane_id: &PlaneId,
    resolved_exe: &Path,
    agy_profile: Option<&crate::plane_discovery::AntigravityProfilePaths>,
) -> Option<String> {
    #[cfg(windows)]
    {
        format_login_command_powershell(plane_id, resolved_exe, agy_profile, false)
    }
    #[cfg(not(windows))]
    {
        format_login_command_posix(plane_id, resolved_exe, agy_profile, false)
    }
}

/// Optional headless/terminal fallback login command for planes that expose an
/// alternate login entry point (for Antigravity: isolated `agy login --no-browser`).
pub fn build_plane_login_fallback_command(
    plane_id: &PlaneId,
    resolved_exe: &Path,
) -> Option<String> {
    build_plane_login_fallback_command_for_profile(plane_id, resolved_exe, None)
}

/// Profile-aware headless fallback login command builder for the host OS shell.
pub fn build_plane_login_fallback_command_for_profile(
    plane_id: &PlaneId,
    resolved_exe: &Path,
    agy_profile: Option<&crate::plane_discovery::AntigravityProfilePaths>,
) -> Option<String> {
    if plane_id.as_str() != skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
        return None;
    }
    #[cfg(windows)]
    {
        format_login_command_powershell(plane_id, resolved_exe, agy_profile, true)
    }
    #[cfg(not(windows))]
    {
        format_login_command_posix(plane_id, resolved_exe, agy_profile, true)
    }
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn posix_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn login_args_for_plane(
    plane_id: &PlaneId,
    agy_profile: Option<&crate::plane_discovery::AntigravityProfilePaths>,
    fallback: bool,
) -> Option<Vec<String>> {
    match (plane_id.as_str(), fallback) {
        (skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID, false) => {
            let mut args = vec!["acp".to_owned()];
            if let Some(profile) = agy_profile {
                args.extend(crate::plane_discovery::antigravity_acp_profile_args(
                    profile,
                ));
            }
            args.push("--login".to_owned());
            Some(args)
        }
        (skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID, true) => {
            Some(vec!["login".to_owned(), "--no-browser".to_owned()])
        }
        (skarn_protocol::CLAUDE_AGENT_PLANE_ID, false) => {
            Some(vec!["auth".to_owned(), "login".to_owned()])
        }
        (skarn_protocol::CODEX_APP_SERVER_PLANE_ID, false) => Some(vec!["login".to_owned()]),
        (skarn_protocol::GEMINI_CLI_ACP_PLANE_ID, false) => Some(Vec::new()),
        _ => None,
    }
}

/// Format an interactive login command for Windows PowerShell (pure helper for cross-platform tests).
pub fn format_login_command_powershell(
    plane_id: &PlaneId,
    resolved_exe: &Path,
    agy_profile: Option<&crate::plane_discovery::AntigravityProfilePaths>,
    fallback: bool,
) -> Option<String> {
    let args = login_args_for_plane(plane_id, agy_profile, fallback)?;
    let clean = skarn_fs::strip_verbatim_path(resolved_exe);
    let exe_quoted = ps_single_quote(&clean.to_string_lossy());
    let mut parts = Vec::new();
    if plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
        if let Some(profile) = agy_profile {
            for (k, v) in crate::plane_discovery::antigravity_isolated_env(profile) {
                parts.push(format!("$env:{k}={}", ps_single_quote(&v)));
            }
        }
    }
    let formatted_args: Vec<String> = args
        .iter()
        .map(|a| {
            if a.contains(' ')
                || a.contains('\'')
                || a.contains('\\')
                || a.contains('/')
                || a.contains(':')
            {
                ps_single_quote(a)
            } else {
                a.clone()
            }
        })
        .collect();
    let call = if formatted_args.is_empty() {
        format!("& {exe_quoted}")
    } else {
        format!("& {exe_quoted} {}", formatted_args.join(" "))
    };
    if parts.is_empty() {
        Some(call)
    } else {
        parts.push(call);
        Some(parts.join("; "))
    }
}

/// Format an interactive login command for POSIX shells (pure helper for cross-platform tests).
pub fn format_login_command_posix(
    plane_id: &PlaneId,
    resolved_exe: &Path,
    agy_profile: Option<&crate::plane_discovery::AntigravityProfilePaths>,
    fallback: bool,
) -> Option<String> {
    let args = login_args_for_plane(plane_id, agy_profile, fallback)?;
    let clean = skarn_fs::strip_verbatim_path(resolved_exe);
    let exe_quoted = posix_single_quote(&clean.to_string_lossy());
    let mut env_prefix = Vec::new();
    if plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
        if let Some(profile) = agy_profile {
            for (k, v) in crate::plane_discovery::antigravity_isolated_env(profile) {
                let val = if v == "1" {
                    "1".to_owned()
                } else {
                    posix_single_quote(&v)
                };
                env_prefix.push(format!("{k}={val}"));
            }
        }
    }
    let formatted_args: Vec<String> = args
        .iter()
        .map(|a| {
            if a.contains(' ')
                || a.contains('\'')
                || a.contains('\\')
                || a.contains('/')
                || a.contains(':')
            {
                posix_single_quote(a)
            } else {
                a.clone()
            }
        })
        .collect();
    let mut tokens = env_prefix;
    tokens.push(exe_quoted);
    tokens.extend(formatted_args);
    Some(tokens.join(" "))
}

/// Concrete removal plan for an installed external coding plane CLI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UninstallTarget {
    /// Remove a dedicated per-plane directory recursively (`<root>/<plane>` or dedicated npm `--prefix`).
    RemoveDirectory(PathBuf),
    /// Remove only the standalone executable (and its empty plane-specific parent dir if safe).
    RemoveExecutable {
        exe: PathBuf,
        prune_empty_parent: Option<PathBuf>,
    },
    /// Remove a globally installed npm package via bounded `npm uninstall -g <pkg>`.
    GlobalNpmPackage { npm: PathBuf, package_name: String },
}

impl UninstallTarget {
    /// Human-readable target shown in the Settings confirmation strip.
    pub fn describe(&self) -> String {
        match self {
            Self::RemoveDirectory(dir) => skarn_fs::display_path(dir),
            Self::RemoveExecutable { exe, .. } => skarn_fs::display_path(exe),
            Self::GlobalNpmPackage { package_name, .. } => format!("npm package {package_name}"),
        }
    }
}

fn normalized_cmp_path(path: &Path) -> String {
    let stripped = skarn_fs::strip_verbatim_path(path);
    let s = stripped
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned();
    #[cfg(windows)]
    {
        s.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

fn is_drive_or_fs_root(path: &Path) -> bool {
    let clean = skarn_fs::strip_verbatim_path(path);
    if clean.parent().is_none() {
        return true;
    }
    let norm = normalized_cmp_path(&clean);
    if norm.is_empty() || norm == "/" {
        return true;
    }
    // Windows drive root (`C:` / `X:` after stripping trailing `/`).
    let bytes = norm.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn protected_system_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for var in [
        "USERPROFILE",
        "HOME",
        "LOCALAPPDATA",
        "APPDATA",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "WINDIR",
        "SystemRoot",
    ] {
        if let Some(val) = std::env::var_os(var) {
            let p = PathBuf::from(val);
            if p.is_absolute() {
                roots.push(p.clone());
                match var {
                    "LOCALAPPDATA" => {
                        roots.push(p.join("Programs"));
                    }
                    "APPDATA" => {
                        roots.push(p.join("npm"));
                        roots.push(p.join("npm").join("node_modules"));
                    }
                    "USERPROFILE" | "HOME" => {
                        roots.push(p.join(".local"));
                        roots.push(p.join(".local").join("bin"));
                        roots.push(p.join(".npm-global"));
                        roots.push(p.join(".npm-global").join("bin"));
                    }
                    _ => {}
                }
            }
        }
    }
    for fixed in [
        r"C:\Windows",
        r"C:\Program Files",
        r"C:\Program Files (x86)",
        "/bin",
        "/sbin",
        "/usr",
        "/usr/bin",
        "/usr/sbin",
        "/usr/local",
        "/usr/local/bin",
        "/usr/local/lib",
        "/opt",
        "/lib",
        "/etc",
        "/var",
        "/home",
        "/Users",
        "/Applications",
        "/root",
    ] {
        roots.push(PathBuf::from(fixed));
    }
    roots
}

fn has_parent_dir_traversal(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// Strictly validate that `dir` is safe to remove recursively as a dedicated per-plane install directory.
/// Refuses drive roots, home directories, `%LOCALAPPDATA%`, `%APPDATA%`, `Program Files`,
/// `Windows`, `/usr`, `/usr/local`, `/bin`, `~/.local/bin`, shared `npm`/`tools` parents, and `..` paths.
pub fn validate_safe_uninstall_dir(dir: &Path) -> Result<PathBuf, String> {
    if !dir.is_absolute() || has_parent_dir_traversal(dir) {
        return Err("Refusing to remove non-absolute or traversal path.".to_owned());
    }
    let clean = skarn_fs::strip_verbatim_path(dir);
    let candidate = if clean.exists() {
        std::fs::canonicalize(&clean)
            .map(|c| skarn_fs::strip_verbatim_path(&c))
            .unwrap_or(clean)
    } else {
        clean
    };
    if is_drive_or_fs_root(&candidate) {
        return Err("Refusing to remove a drive or filesystem root.".to_owned());
    }
    let norm = normalized_cmp_path(&candidate);
    for protected in protected_system_roots() {
        if norm == normalized_cmp_path(&protected) {
            return Err(format!(
                "Refusing to remove protected system or user directory {}.",
                skarn_fs::display_path(&candidate)
            ));
        }
    }
    let leaf = candidate
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if matches!(
        leaf.as_str(),
        "" | "bin"
            | "sbin"
            | "lib"
            | "npm"
            | "node_modules"
            | ".bin"
            | ".local"
            | ".npm-global"
            | "tools"
            | "programs"
            | "skarn"
            | "skarn-tools"
    ) {
        return Err(format!(
            "Refusing to remove shared directory {}.",
            skarn_fs::display_path(&candidate)
        ));
    }
    Ok(candidate)
}

fn validate_safe_uninstall_file(exe: &Path) -> Result<PathBuf, String> {
    if !exe.is_absolute() || has_parent_dir_traversal(exe) {
        return Err("Refusing to remove non-absolute or traversal executable path.".to_owned());
    }
    let clean = skarn_fs::strip_verbatim_path(exe);
    if is_drive_or_fs_root(&clean) {
        return Err("Refusing to remove a root path.".to_owned());
    }
    if clean.is_dir() {
        return Err("Expected an executable file, found a directory.".to_owned());
    }
    let norm = normalized_cmp_path(&clean);
    for sys_prefix in [
        "c:/windows/",
        "c:/program files/",
        "c:/program files (x86)/",
        "/bin/",
        "/sbin/",
        "/usr/bin/",
        "/usr/sbin/",
    ] {
        if norm.starts_with(sys_prefix) {
            return Err(format!(
                "Refusing to remove system executable {}.",
                skarn_fs::display_path(&clean)
            ));
        }
    }
    Ok(clean)
}

fn is_plane_specific_leaf(dir: &Path, plane_id: &PlaneId) -> bool {
    let Some(bin) = bin_name_for_plane(plane_id) else {
        return false;
    };
    let leaf = dir
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    leaf == bin || leaf == format!("{bin}-cli")
}

/// Build the strictly validated [`UninstallTarget`] for removing `plane_id`'s local CLI.
pub fn plan_plane_uninstall(
    plane_id: &PlaneId,
    resolved_exe: &Path,
    custom_install_root: Option<&Path>,
    npm_path: Option<PathBuf>,
) -> Result<UninstallTarget, String> {
    let Some(bin_name) = bin_name_for_plane(plane_id) else {
        return Err("Uninstall is only supported for external coding planes.".to_owned());
    };
    let clean_exe = skarn_fs::strip_verbatim_path(resolved_exe);

    // 1. npm-managed install: dedicated per-plane `--prefix` vs shared global npm prefix.
    if let Some(pkg) = npm_package_for_plane(plane_id) {
        if let Some(prefix) = detect_npm_prefix_root(&clean_exe, pkg) {
            let norm_exe = normalized_cmp_path(&clean_exe);
            let is_local_bin_layout = norm_exe.contains("/node_modules/.bin/");
            if is_local_bin_layout
                && is_plane_specific_leaf(&prefix, plane_id)
                && validate_safe_uninstall_dir(&prefix).is_ok()
            {
                let safe_dir = validate_safe_uninstall_dir(&prefix)?;
                return Ok(UninstallTarget::RemoveDirectory(safe_dir));
            }
            let Some(npm) = npm_path else {
                return Err(format!(
                    "Node.js / npm is required to uninstall global package {pkg}."
                ));
            };
            return Ok(UninstallTarget::GlobalNpmPackage {
                npm,
                package_name: pkg.to_owned(),
            });
        }
    }

    // 2. Skarn-managed custom install directory (`<custom_install_root>/<plane>`).
    if is_inside_custom_install_root(&clean_exe, custom_install_root, plane_id) {
        if let Some(root) = custom_install_root {
            if let Some(subdir) = plane_install_subdir(plane_id, root) {
                let safe_dir = validate_safe_uninstall_dir(&subdir)?;
                return Ok(UninstallTarget::RemoveDirectory(safe_dir));
            }
        }
    }

    // 3. Standalone vendor binary (never delete a shared `bin/` parent).
    let safe_exe = validate_safe_uninstall_file(&clean_exe)?;
    let exe_stem = safe_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if exe_stem != bin_name {
        return Err(format!(
            "Refusing to remove unexpected binary name {}.",
            skarn_fs::display_path(&safe_exe)
        ));
    }
    let prune_empty_parent = safe_exe.parent().and_then(|parent| {
        (is_plane_specific_leaf(parent, plane_id) && validate_safe_uninstall_dir(parent).is_ok())
            .then(|| parent.to_path_buf())
    });
    Ok(UninstallTarget::RemoveExecutable {
        exe: safe_exe,
        prune_empty_parent,
    })
}

/// Strategy describing how a single plane CLI install executes and resolves.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallPlan {
    pub plane_id: PlaneId,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub target_dir: PathBuf,
    /// When `Some`, resolve the installed binary via `npm_prefix_candidate_paths` in this dir.
    pub npm_prefix_dir: Option<PathBuf>,
    /// When `Some`, relocate a newly-installed standalone binary to this path.
    pub relocate_to: Option<PathBuf>,
    /// Candidate default locations where an official installer script writes its binary.
    pub default_candidates: Vec<PathBuf>,
    pub bin_name: String,
    pub display_name: &'static str,
}

/// Build the concrete OS-accurate [`InstallPlan`] for `plane_id` targeting `target_root`.
///
/// Pure planning helper (injectable `npm_path` so unit tests stay hermetic and offline).
pub fn build_install_plan(
    plane_id: &PlaneId,
    target_root: &Path,
    use_custom_root: bool,
    npm_path: Option<PathBuf>,
) -> Result<InstallPlan, ProtocolErrorDto> {
    let display_name = managed_plane_display_name(plane_id);
    let Some(bin_name) = bin_name_for_plane(plane_id) else {
        return Err(ProtocolErrorDto::new(
            "unsupported_plane_install",
            "One-click install is only supported for external coding planes.",
            false,
        ));
    };
    let Some(target_dir) = plane_install_subdir(plane_id, target_root) else {
        return Err(ProtocolErrorDto::new(
            "unsupported_plane_install",
            "One-click install is only supported for external coding planes.",
            false,
        ));
    };

    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
            let (program, args) =
                official_script_command(ANTIGRAVITY_INSTALL_PS1_URL, ANTIGRAVITY_INSTALL_SH_URL);
            let relocate_to = if use_custom_root {
                relocated_binary_path(plane_id, target_root)
            } else {
                None
            };
            Ok(InstallPlan {
                plane_id: plane_id.clone(),
                program,
                args,
                target_dir,
                npm_prefix_dir: None,
                relocate_to,
                default_candidates: agy_fallback_paths(),
                bin_name: bin_name.to_owned(),
                display_name,
            })
        }
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => {
            if use_custom_root {
                if let Some(npm) = npm_path {
                    return Ok(InstallPlan {
                        plane_id: plane_id.clone(),
                        program: npm,
                        args: vec![
                            "install".to_owned(),
                            "--prefix".to_owned(),
                            target_dir.to_string_lossy().into_owned(),
                            "--no-audit".to_owned(),
                            "--no-fund".to_owned(),
                            CLAUDE_NPM_PACKAGE.to_owned(),
                        ],
                        target_dir: target_dir.clone(),
                        npm_prefix_dir: Some(target_dir),
                        relocate_to: None,
                        default_candidates: Vec::new(),
                        bin_name: bin_name.to_owned(),
                        display_name,
                    });
                }
            }
            let (program, args) =
                official_script_command(CLAUDE_INSTALL_PS1_URL, CLAUDE_INSTALL_SH_URL);
            let relocate_to = if use_custom_root {
                relocated_binary_path(plane_id, target_root)
            } else {
                None
            };
            Ok(InstallPlan {
                plane_id: plane_id.clone(),
                program,
                args,
                target_dir,
                npm_prefix_dir: None,
                relocate_to,
                default_candidates: user_local_cli_fallback_paths(bin_name),
                bin_name: bin_name.to_owned(),
                display_name,
            })
        }
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => {
            let Some(npm) = npm_path else {
                return Err(ProtocolErrorDto::new(
                    "missing_npm",
                    "Node.js / npm is required to install Codex. Install Node.js (https://nodejs.org) and click Install again.",
                    false,
                ));
            };
            Ok(InstallPlan {
                plane_id: plane_id.clone(),
                program: npm,
                args: vec![
                    "install".to_owned(),
                    "--prefix".to_owned(),
                    target_dir.to_string_lossy().into_owned(),
                    "--no-audit".to_owned(),
                    "--no-fund".to_owned(),
                    CODEX_NPM_PACKAGE.to_owned(),
                ],
                target_dir: target_dir.clone(),
                npm_prefix_dir: Some(target_dir),
                relocate_to: None,
                default_candidates: Vec::new(),
                bin_name: bin_name.to_owned(),
                display_name,
            })
        }
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
            let Some(npm) = npm_path else {
                return Err(ProtocolErrorDto::new(
                    "missing_npm",
                    "Node.js / npm is required to install Gemini CLI. Install Node.js (https://nodejs.org) and click Install again.",
                    false,
                ));
            };
            Ok(InstallPlan {
                plane_id: plane_id.clone(),
                program: npm,
                args: vec![
                    "install".to_owned(),
                    "--prefix".to_owned(),
                    target_dir.to_string_lossy().into_owned(),
                    "--no-audit".to_owned(),
                    "--no-fund".to_owned(),
                    GEMINI_NPM_PACKAGE.to_owned(),
                ],
                target_dir: target_dir.clone(),
                npm_prefix_dir: Some(target_dir),
                relocate_to: None,
                default_candidates: Vec::new(),
                bin_name: bin_name.to_owned(),
                display_name,
            })
        }
        _ => Err(ProtocolErrorDto::new(
            "unsupported_plane_install",
            "One-click install is only supported for external coding planes.",
            false,
        )),
    }
}

fn official_script_command(ps1_url: &str, sh_url: &str) -> (PathBuf, Vec<String>) {
    #[cfg(windows)]
    {
        let _ = sh_url;
        (
            PathBuf::from("powershell.exe"),
            vec![
                "-NoProfile".to_owned(),
                "-ExecutionPolicy".to_owned(),
                "Bypass".to_owned(),
                "-Command".to_owned(),
                format!("irm {ps1_url} | iex"),
            ],
        )
    }
    #[cfg(not(windows))]
    {
        let _ = ps1_url;
        (
            PathBuf::from("bash"),
            vec!["-c".to_owned(), format!("curl -fsSL {sh_url} | bash")],
        )
    }
}

fn sanitize_output_snippet(stdout: &str, stderr: &str) -> Option<String> {
    let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (true, true) => return None,
        (false, true) => stdout.trim().to_owned(),
        (true, false) => stderr.trim().to_owned(),
        (false, false) => format!("{}\n{}", stderr.trim(), stdout.trim()),
    };
    let clean = sanitize_diagnostic_text(&combined)
        .replace("Claude Code", "Claude Agent")
        .replace("claude code", "Claude Agent");
    if clean.is_empty() {
        return None;
    }
    let count = clean.chars().count();
    if count <= MAX_OUTPUT_SNIPPET_CHARS {
        Some(clean)
    } else {
        let tail: String = clean
            .chars()
            .skip(count - MAX_OUTPUT_SNIPPET_CHARS)
            .collect();
        Some(format!("…{tail}"))
    }
}

fn concise_install_error(
    display_name: &str,
    exit_code: Option<i32>,
    snippet: Option<&str>,
) -> String {
    if let Some(text) = snippet {
        if let Some(line) = text.lines().map(str::trim).find(|l| !l.is_empty()) {
            let mut s = line.to_owned();
            if s.chars().count() > 140 {
                s = s.chars().take(139).collect();
                s.push('…');
            }
            return s;
        }
    }
    match exit_code {
        Some(code) => format!("{display_name} install failed (exit {code})."),
        None => format!("{display_name} install failed."),
    }
}

/// Default timeout waiting for `agy acp --login` to print its Google OAuth URL.
pub const LOGIN_URL_TIMEOUT: Duration = Duration::from_secs(15);

/// Default idle timeout while waiting for the user to paste an authorization code.
pub const LOGIN_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Default timeout waiting for `agy acp --login` to finish after receiving a code on stdin.
pub const LOGIN_VERIFY_TIMEOUT: Duration = Duration::from_secs(25);

/// Maximum single stdout/stderr line accepted from `agy acp --login` (16 KiB).
const MAX_LOGIN_LINE_BYTES: usize = 16 * 1024;

/// Configurable timeouts for [`PlaneLoginController`] (overridable in unit tests).
#[derive(Clone, Copy, Debug)]
pub struct PlaneLoginTimeouts {
    pub url_timeout: Duration,
    pub idle_timeout: Duration,
    pub verify_timeout: Duration,
    pub probe_timeout: Duration,
}

impl Default for PlaneLoginTimeouts {
    fn default() -> Self {
        Self {
            url_timeout: LOGIN_URL_TIMEOUT,
            idle_timeout: LOGIN_IDLE_TIMEOUT,
            verify_timeout: LOGIN_VERIFY_TIMEOUT,
            probe_timeout: crate::plane_discovery::MODEL_DISCOVERY_TIMEOUT,
        }
    }
}

/// Return `true` when `line` contains an `"Open this link"` prompt hint (ANSI-stripped).
pub fn line_hints_oauth_prompt(line: &str) -> bool {
    crate::plane_discovery::strip_ansi_codes(line)
        .to_ascii_lowercase()
        .contains("open this link")
}

/// Extract a validated `https://` OAuth authorization URL from a CLI stdout/stderr line.
///
/// Strips ANSI escape sequences, tolerates leading indentation (as emitted by `agy acp --login`),
/// and accepts either `https://accounts.google.com/...` directly or any valid `https://` URL
/// appearing on or after an `"Open this link"` prompt line. Rejects non-HTTPS and unrelated URLs.
pub fn extract_oauth_url_from_line(line: &str, after_prompt_hint: bool) -> Option<String> {
    let cleaned = crate::plane_discovery::strip_ansi_codes(line);
    let line_has_hint = cleaned.to_ascii_lowercase().contains("open this link");
    let mut rest = cleaned.trim();
    while let Some(pos) = rest.find("https://") {
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')'))
            .unwrap_or(tail.len());
        let candidate = tail[..end].trim_end_matches(['.', ',', ';', ':']);
        if let Ok(parsed) = url::Url::parse(candidate) {
            if parsed.scheme() == "https" {
                if let Some(host) = parsed.host_str() {
                    if host.eq_ignore_ascii_case("accounts.google.com")
                        || line_has_hint
                        || after_prompt_hint
                    {
                        return Some(candidate.to_owned());
                    }
                }
            }
        }
        rest = &tail["https://".len()..];
    }
    None
}

enum LoginStreamEvent {
    Line { is_stderr: bool, line: String },
    Closed,
}

struct ActiveLoginSession {
    generation: u64,
    cancel_tx: Option<tokio::sync::oneshot::Sender<()>>,
    stdin_tx: Option<tokio::sync::oneshot::Sender<String>>,
    code_submitted: Arc<AtomicBool>,
    child_pid: Option<u32>,
    done_rx: Option<tokio::sync::oneshot::Receiver<()>>,
}

/// Manages in-process, piped-stdio OAuth sign-in flows for Antigravity (`agy acp --login`).
///
/// Security invariants:
/// - Never logs, persists, or echoes submitted authorization codes or emails/tokens.
/// - Runs with `CREATE_NO_WINDOW` on Windows and isolated `process_group(0)` on Unix.
/// - Kills any prior active login child before spawning a replacement.
/// - Enforces bounded URL (15s), idle (5m), and verification (25s) timeouts.
/// - Terminates active child process trees on cancel and drop.
pub struct PlaneLoginController {
    active: Mutex<BTreeMap<PlaneId, ActiveLoginSession>>,
    next_gen: AtomicU64,
    timeouts: Mutex<PlaneLoginTimeouts>,
}

impl Default for PlaneLoginController {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PlaneLoginController {
    fn drop(&mut self) {
        self.cancel_all_sync();
    }
}

impl PlaneLoginController {
    pub fn new() -> Self {
        Self::with_timeouts(PlaneLoginTimeouts::default())
    }

    pub fn with_timeouts(timeouts: PlaneLoginTimeouts) -> Self {
        Self {
            active: Mutex::new(BTreeMap::new()),
            next_gen: AtomicU64::new(1),
            timeouts: Mutex::new(timeouts),
        }
    }

    pub fn set_timeouts(&self, timeouts: PlaneLoginTimeouts) {
        *self.timeouts.lock().unwrap_or_else(|p| p.into_inner()) = timeouts;
    }

    fn is_current(&self, plane_id: &PlaneId, generation: u64) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(plane_id)
            .is_some_and(|s| s.generation == generation)
    }

    fn set_child_pid(&self, plane_id: &PlaneId, generation: u64, pid: Option<u32>) {
        if let Some(session) = self
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(plane_id)
        {
            if session.generation == generation {
                session.child_pid = pid;
            }
        }
    }

    fn finish_session(&self, plane_id: &PlaneId, generation: u64) {
        let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
        if map
            .get(plane_id)
            .is_some_and(|s| s.generation == generation)
        {
            map.remove(plane_id);
        }
    }

    /// Synchronously cancel all active login flows and kill any unreaped child trees.
    pub fn cancel_all_sync(&self) {
        let drained: Vec<ActiveLoginSession> = {
            let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
            map.values_mut().for_each(|_| {});
            std::mem::take(&mut *map).into_values().collect()
        };
        for mut session in drained {
            if let Some(tx) = session.cancel_tx.take() {
                let _ = tx.send(());
            }
            if let Some(pid) = session.child_pid.take() {
                terminate_pid_tree_sync(pid);
            }
        }
    }

    /// Cancel any active login session for `plane_id` and reset `login_flow` to `Idle`.
    pub fn cancel_login(
        &self,
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        log: &Arc<EventLog>,
        plane_id: &PlaneId,
    ) {
        let prev = self
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(plane_id);
        if let Some(mut session) = prev {
            if let Some(tx) = session.cancel_tx.take() {
                let _ = tx.send(());
            }
        }
        updater.set_login_flow(log, plane_id, PlaneLoginFlowState::Idle);
    }

    /// Submit a pasted authorization code or redirect URL to an active `AwaitingCode` session.
    ///
    /// Never logs, persists, or echoes `code`. Empty/whitespace input is rejected with
    /// `empty_login_code` while keeping the `AwaitingCode` state (and identical `auth_url`) open.
    pub fn submit_code(
        &self,
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        log: &Arc<EventLog>,
        plane_id: &PlaneId,
        code: &str,
    ) -> Result<(), ProtocolErrorDto> {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            let current_auth_url = match updater
                .snapshot()
                .get(plane_id)
                .and_then(|u| u.login_flow.clone())
            {
                Some(PlaneLoginFlowState::AwaitingCode { auth_url, .. }) => Some(auth_url),
                _ => None,
            };
            if let Some(auth_url) = current_auth_url {
                updater.set_login_flow(
                    log,
                    plane_id,
                    PlaneLoginFlowState::AwaitingCode {
                        auth_url,
                        message: "Paste the authorization code or callback URL first.".to_owned(),
                    },
                );
            }
            return Err(ProtocolErrorDto::new(
                "empty_login_code",
                "Paste the authorization code or callback URL first.",
                false,
            ));
        }

        let (stdin_tx, code_submitted) = {
            let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = map.get_mut(plane_id) else {
                return Err(ProtocolErrorDto::new(
                    "no_active_login",
                    "No active sign-in flow is waiting for a code.",
                    false,
                ));
            };
            let Some(tx) = session.stdin_tx.take() else {
                return Err(ProtocolErrorDto::new(
                    "no_active_login",
                    "Sign-in is not currently waiting for a code.",
                    false,
                ));
            };
            session.code_submitted.store(true, AtomicOrdering::Release);
            (tx, Arc::clone(&session.code_submitted))
        };

        updater.set_login_flow(
            log,
            plane_id,
            PlaneLoginFlowState::Verifying {
                message: "Completing sign-in & loading models…".to_owned(),
            },
        );
        if stdin_tx.send(trimmed.to_owned()).is_err() {
            code_submitted.store(false, AtomicOrdering::Release);
            return Err(ProtocolErrorDto::new(
                "login_process_closed",
                "The sign-in process ended before accepting the code. Click Try again.",
                true,
            ));
        }
        Ok(())
    }

    /// Start a piped OAuth login flow for Antigravity (`agy acp <profile_args> --login`).
    ///
    /// Cancels any previous Antigravity login child process first so no orphaned `agy` remains.
    pub fn start_antigravity_login(
        self: &Arc<Self>,
        updater: Arc<crate::plane_updater::PlaneUpdater>,
        log: Arc<EventLog>,
        exe: PathBuf,
        profile: crate::plane_discovery::AntigravityProfilePaths,
        local_only: bool,
    ) -> Result<(), ProtocolErrorDto> {
        if local_only {
            return Err(ProtocolErrorDto::new(
                "local_only_mode",
                "Sign-in is disabled in Local-only privacy mode.",
                false,
            ));
        }
        let plane_id = PlaneId::antigravity_acp();
        let timeouts = *self.timeouts.lock().unwrap_or_else(|p| p.into_inner());
        let generation = self.next_gen.fetch_add(1, AtomicOrdering::AcqRel);
        let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let code_submitted = Arc::new(AtomicBool::new(false));

        let prev_session = {
            let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(
                plane_id.clone(),
                ActiveLoginSession {
                    generation,
                    cancel_tx: Some(cancel_tx),
                    stdin_tx: None,
                    code_submitted: Arc::clone(&code_submitted),
                    child_pid: None,
                    done_rx: Some(done_rx),
                },
            )
        };
        if let Some(mut prev) = prev_session {
            if let Some(tx) = prev.cancel_tx.take() {
                let _ = tx.send(());
            }
            // Also pass `prev.done_rx` + `prev.child_pid` into the task so the old child
            // finishes tearing down before the new `agy --login` touches the profile dir.
            let prev_done = prev.done_rx.take();
            let prev_pid = prev.child_pid.take();
            updater.set_login_flow(
                &log,
                &plane_id,
                PlaneLoginFlowState::Starting {
                    message: "Opening Google sign-in…".to_owned(),
                },
            );
            let controller = Arc::clone(self);
            crate::async_rt::spawn(async move {
                let _done_guard = done_tx;
                if let Some(rx) = prev_done {
                    if tokio::time::timeout(Duration::from_secs(2), rx)
                        .await
                        .is_err()
                    {
                        if let Some(pid) = prev_pid {
                            terminate_pid_tree_sync(pid);
                        }
                    }
                }
                controller
                    .run_antigravity_login_task(
                        generation,
                        plane_id,
                        updater,
                        log,
                        exe,
                        profile,
                        timeouts,
                        code_submitted,
                        &mut cancel_rx,
                    )
                    .await;
            });
            return Ok(());
        }

        updater.set_login_flow(
            &log,
            &plane_id,
            PlaneLoginFlowState::Starting {
                message: "Opening Google sign-in…".to_owned(),
            },
        );
        let controller = Arc::clone(self);
        crate::async_rt::spawn(async move {
            let _done_guard = done_tx;
            controller
                .run_antigravity_login_task(
                    generation,
                    plane_id,
                    updater,
                    log,
                    exe,
                    profile,
                    timeouts,
                    code_submitted,
                    &mut cancel_rx,
                )
                .await;
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_antigravity_login_task(
        self: Arc<Self>,
        generation: u64,
        plane_id: PlaneId,
        updater: Arc<crate::plane_updater::PlaneUpdater>,
        log: Arc<EventLog>,
        exe: PathBuf,
        profile: crate::plane_discovery::AntigravityProfilePaths,
        timeouts: PlaneLoginTimeouts,
        code_submitted: Arc<AtomicBool>,
        cancel_rx: &mut tokio::sync::oneshot::Receiver<()>,
    ) {
        if !self.is_current(&plane_id, generation) {
            return;
        }
        if let Err(err) = crate::plane_discovery::ensure_antigravity_profile_dirs(&profile) {
            let msg = crate::plane_discovery::sanitize_probe_diagnostic(&format!(
                "Could not prepare Antigravity profile: {err}"
            ));
            if self.is_current(&plane_id, generation) {
                self.finish_session(&plane_id, generation);
                updater.set_login_flow(
                    &log,
                    &plane_id,
                    PlaneLoginFlowState::Failed { message: msg },
                );
            }
            return;
        }

        let profile_args = crate::plane_discovery::antigravity_acp_profile_args(&profile);
        let mut args = Vec::with_capacity(2 + profile_args.len());
        args.push("acp".to_owned());
        args.extend(profile_args.iter().cloned());
        args.push("--login".to_owned());

        let env_pairs = crate::plane_discovery::antigravity_isolated_env(&profile);
        let env_refs: Vec<(&str, &str)> = env_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let cwd = crate::cli_process::canonical_cwd_path(&std::env::temp_dir());

        let mut child = match ManagedChild::spawn(&exe, &args, &cwd, &env_refs, true) {
            Ok(c) => c,
            Err(err) => {
                let msg = crate::plane_discovery::sanitize_probe_diagnostic(&format!(
                    "Could not start Antigravity sign-in: {err}"
                ));
                if self.is_current(&plane_id, generation) {
                    self.finish_session(&plane_id, generation);
                    updater.set_login_flow(
                        &log,
                        &plane_id,
                        PlaneLoginFlowState::Failed { message: msg },
                    );
                }
                return;
            }
        };
        self.set_child_pid(&plane_id, generation, child.pid());

        let Some(mut stdin) = child.take_stdin() else {
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if self.is_current(&plane_id, generation) {
                self.finish_session(&plane_id, generation);
                updater.set_login_flow(
                    &log,
                    &plane_id,
                    PlaneLoginFlowState::Failed {
                        message: "Sign-in stdin pipe unavailable.".to_owned(),
                    },
                );
            }
            return;
        };

        let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<LoginStreamEvent>(64);
        let stdout_ring = StderrRing::new();
        let stderr_ring = StderrRing::new();
        let stdout_task = child.take_stdout().map(|stdout| {
            let tx = line_tx.clone();
            let ring = stdout_ring.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut buf = Vec::with_capacity(1024);
                while let Ok(BoundedLine::Line(line)) =
                    read_bounded_line(&mut reader, &mut buf, MAX_LOGIN_LINE_BYTES).await
                {
                    ring.push(line.as_bytes());
                    ring.push(b"\n");
                    let _ = tx
                        .send(LoginStreamEvent::Line {
                            is_stderr: false,
                            line,
                        })
                        .await;
                }
                let _ = tx.send(LoginStreamEvent::Closed).await;
            })
        });
        let stderr_task = child.take_stderr().map(|stderr| {
            let tx = line_tx.clone();
            let ring = stderr_ring.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut buf = Vec::with_capacity(1024);
                while let Ok(BoundedLine::Line(line)) =
                    read_bounded_line(&mut reader, &mut buf, MAX_LOGIN_LINE_BYTES).await
                {
                    ring.push(line.as_bytes());
                    ring.push(b"\n");
                    let _ = tx
                        .send(LoginStreamEvent::Line {
                            is_stderr: true,
                            line,
                        })
                        .await;
                }
                let _ = tx.send(LoginStreamEvent::Closed).await;
            })
        });
        drop(line_tx);

        // Phase A: Wait for OAuth URL (bounded by `url_timeout`), or early exit.
        let mut saw_prompt_stdout = false;
        let mut saw_prompt_stderr = false;
        let mut auth_url: Option<String> = None;
        let mut exit_status: Option<std::process::ExitStatus> = None;
        let url_deadline = tokio::time::Instant::now() + timeouts.url_timeout;
        let mut cancelled = false;
        let mut timed_out_msg: Option<String> = None;

        while auth_url.is_none() && exit_status.is_none() {
            tokio::select! {
                biased;
                _ = &mut *cancel_rx => {
                    cancelled = true;
                    break;
                }
                _ = tokio::time::sleep_until(url_deadline) => {
                    timed_out_msg = Some(format!(
                        "Sign-in link did not appear within {}s. Click Try again.",
                        timeouts.url_timeout.as_secs()
                    ));
                    break;
                }
                status = child.wait() => {
                    exit_status = status.ok();
                    break;
                }
                maybe_ev = line_rx.recv() => {
                    match maybe_ev {
                        Some(LoginStreamEvent::Line { is_stderr, line }) => {
                            let hint = if is_stderr {
                                &mut saw_prompt_stderr
                            } else {
                                &mut saw_prompt_stdout
                            };
                            if let Some(url) = extract_oauth_url_from_line(&line, *hint) {
                                auth_url = Some(url);
                                break;
                            }
                            if line_hints_oauth_prompt(&line) {
                                *hint = true;
                            }
                        }
                        Some(LoginStreamEvent::Closed) => {}
                        None => {
                            exit_status = child.wait().await.ok();
                            break;
                        }
                    }
                }
            }
        }

        if cancelled {
            drop(stdin);
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            self.finish_session(&plane_id, generation);
            return;
        }

        // Phase B: If an OAuth URL appeared, publish `AwaitingCode` and wait for code / exit / idle timeout.
        let mut submitted_code: Option<String> = None;
        if let Some(url) = auth_url {
            let (code_tx, mut code_rx) = tokio::sync::oneshot::channel::<String>();
            let installed = {
                let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(session) = map.get_mut(&plane_id) {
                    if session.generation == generation {
                        session.stdin_tx = Some(code_tx);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if !installed {
                drop(stdin);
                child.terminate_tree().await;
                self.set_child_pid(&plane_id, generation, None);
                if let Some(t) = stdout_task {
                    t.abort();
                }
                if let Some(t) = stderr_task {
                    t.abort();
                }
                return;
            }
            if !code_submitted.load(AtomicOrdering::Acquire) {
                updater.set_login_flow(
                    &log,
                    &plane_id,
                    PlaneLoginFlowState::AwaitingCode {
                        auth_url: url,
                        message: "Paste the authorization code or callback URL from your browser."
                            .to_owned(),
                    },
                );
            }

            let idle_deadline = tokio::time::Instant::now() + timeouts.idle_timeout;
            while exit_status.is_none() && submitted_code.is_none() && timed_out_msg.is_none() {
                tokio::select! {
                    biased;
                    _ = &mut *cancel_rx => {
                        cancelled = true;
                        break;
                    }
                    code_res = &mut code_rx => {
                        match code_res {
                            Ok(code) => {
                                submitted_code = Some(code);
                                break;
                            }
                            Err(_) => {
                                cancelled = true;
                                break;
                            }
                        }
                    }
                    _ = tokio::time::sleep_until(idle_deadline) => {
                        timed_out_msg = Some(
                            "Sign-in timed out after waiting for a code. Click Try again."
                                .to_owned(),
                        );
                        break;
                    }
                    status = child.wait() => {
                        exit_status = status.ok();
                        break;
                    }
                    maybe_ev = line_rx.recv() => {
                        if maybe_ev.is_none() {
                            exit_status = child.wait().await.ok();
                            break;
                        }
                    }
                }
            }
        }

        if cancelled {
            drop(stdin);
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            self.finish_session(&plane_id, generation);
            return;
        }

        // Phase C: Write submitted code to child stdin and wait for exit (bounded by `verify_timeout`).
        if let Some(ref code) = submitted_code {
            let mut payload = String::with_capacity(code.len() + 1);
            payload.push_str(code);
            payload.push('\n');
            if let Err(err) = stdin.write_all(payload.as_bytes()).await {
                drop(stdin);
                child.terminate_tree().await;
                self.set_child_pid(&plane_id, generation, None);
                if let Some(t) = stdout_task {
                    t.abort();
                }
                if let Some(t) = stderr_task {
                    t.abort();
                }
                if self.is_current(&plane_id, generation) {
                    let msg = crate::plane_discovery::sanitize_login_diagnostic(
                        &format!("Could not send code to sign-in process: {err}"),
                        submitted_code.as_deref(),
                    );
                    self.finish_session(&plane_id, generation);
                    updater.set_login_flow(
                        &log,
                        &plane_id,
                        PlaneLoginFlowState::Failed { message: msg },
                    );
                }
                return;
            }
            let _ = stdin.flush().await;
            drop(stdin);

            let verify_deadline = tokio::time::Instant::now() + timeouts.verify_timeout;
            while exit_status.is_none() && timed_out_msg.is_none() {
                tokio::select! {
                    biased;
                    _ = &mut *cancel_rx => {
                        cancelled = true;
                        break;
                    }
                    _ = tokio::time::sleep_until(verify_deadline) => {
                        timed_out_msg = Some(format!(
                            "Sign-in timed out after {}s while verifying. Click Try again.",
                            timeouts.verify_timeout.as_secs()
                        ));
                        break;
                    }
                    status = child.wait() => {
                        exit_status = status.ok();
                        break;
                    }
                    maybe_ev = line_rx.recv() => {
                        if maybe_ev.is_none() {
                            exit_status = child.wait().await.ok();
                            break;
                        }
                    }
                }
            }
        } else {
            drop(stdin);
        }

        if cancelled {
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            self.finish_session(&plane_id, generation);
            return;
        }

        if let Some(timeout_msg) = timed_out_msg {
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            if self.is_current(&plane_id, generation) {
                self.finish_session(&plane_id, generation);
                updater.set_login_flow(
                    &log,
                    &plane_id,
                    PlaneLoginFlowState::Failed {
                        message: timeout_msg,
                    },
                );
            }
            return;
        }

        // Child exited cleanly or with error; clear live PID immediately.
        self.set_child_pid(&plane_id, generation, None);
        let stderr_tail = match stderr_task {
            Some(t) => finish_stderr_drain(t, &stderr_ring).await,
            None => String::new(),
        };
        let stdout_tail = match stdout_task {
            Some(t) => finish_stderr_drain(t, &stdout_ring).await,
            None => String::new(),
        };
        drop(line_rx);

        if !self.is_current(&plane_id, generation) {
            return;
        }

        match exit_status {
            Some(status) if status.success() => {
                // Force-resync the `usage-home` bridge immediately so quota reads switch to the new account.
                let _ = crate::plane_discovery::sync_antigravity_usage_home(&profile, true);
                // Immediately probe the isolated ACP profile to update auth_state, account_label, and live models.
                let probe_res = crate::plane_discovery::probe_antigravity_acp(
                    &exe,
                    &profile_args,
                    &env_refs,
                    timeouts.probe_timeout,
                )
                .await;
                if !self.is_current(&plane_id, generation) {
                    return;
                }
                let next_flow = match &probe_res {
                    crate::plane_discovery::AgyAcpProbeResult::AuthRequired { .. } => {
                        PlaneLoginFlowState::Failed {
                            message: "Sign-in did not complete. Click Try again.".to_owned(),
                        }
                    }
                    _ => PlaneLoginFlowState::Idle,
                };
                self.finish_session(&plane_id, generation);
                updater.apply_antigravity_probe_result(&log, &plane_id, probe_res, Some(next_flow));
            }
            status_opt => {
                let raw_err = if !stderr_tail.trim().is_empty() {
                    stderr_tail.as_str()
                } else {
                    stdout_tail.as_str()
                };
                let sanitized = crate::plane_discovery::sanitize_login_diagnostic(
                    raw_err,
                    submitted_code.as_deref(),
                );
                let message = if !sanitized.is_empty() {
                    sanitized
                } else if let Some(code) = status_opt.and_then(|s| s.code()) {
                    format!("Sign-in failed (exit {code}).")
                } else {
                    "Sign-in failed. Click Try again.".to_owned()
                };
                self.finish_session(&plane_id, generation);
                updater.set_login_flow(&log, &plane_id, PlaneLoginFlowState::Failed { message });
            }
        }
    }
}

/// Drop-guard wrapper around `Arc<PlaneLoginController>` so dropping the last
/// `SkarnRuntime` clone synchronously kills any live login child process tree
/// even while a background task still holds an `Arc<PlaneLoginController>`.
pub struct PlaneLoginGuard {
    controller: Arc<PlaneLoginController>,
}

impl Default for PlaneLoginGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PlaneLoginGuard {
    fn drop(&mut self) {
        self.controller.cancel_all_sync();
    }
}

impl PlaneLoginGuard {
    pub fn new() -> Self {
        Self {
            controller: Arc::new(PlaneLoginController::new()),
        }
    }

    pub fn controller(&self) -> Arc<PlaneLoginController> {
        Arc::clone(&self.controller)
    }

    pub fn start_antigravity_login(
        &self,
        updater: Arc<crate::plane_updater::PlaneUpdater>,
        log: Arc<EventLog>,
        exe: PathBuf,
        profile: crate::plane_discovery::AntigravityProfilePaths,
        local_only: bool,
    ) -> Result<(), ProtocolErrorDto> {
        self.controller
            .start_antigravity_login(updater, log, exe, profile, local_only)
    }

    pub fn submit_code(
        &self,
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        log: &Arc<EventLog>,
        plane_id: &PlaneId,
        code: &str,
    ) -> Result<(), ProtocolErrorDto> {
        self.controller.submit_code(updater, log, plane_id, code)
    }

    pub fn cancel_login(
        &self,
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        log: &Arc<EventLog>,
        plane_id: &PlaneId,
    ) {
        self.controller.cancel_login(updater, log, plane_id);
    }

    pub fn cancel_all_sync(&self) {
        self.controller.cancel_all_sync();
    }
}

/// Manages explicit user-triggered one-click CLI installs for external coding planes.
pub struct PlaneInstaller {
    states: Mutex<BTreeMap<PlaneId, PlaneInstallState>>,
    in_flight: Arc<Mutex<BTreeSet<PlaneId>>>,
    timeout: Duration,
}

impl Default for PlaneInstaller {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaneInstaller {
    pub fn new() -> Self {
        Self {
            states: Mutex::new(BTreeMap::new()),
            in_flight: Arc::new(Mutex::new(BTreeSet::new())),
            timeout: INSTALL_COMMAND_TIMEOUT,
        }
    }

    /// Return the current cached install state map (secret-free).
    pub fn snapshot(&self) -> BTreeMap<PlaneId, PlaneInstallState> {
        self.states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn emit_snapshot(&self, log: &EventLog) {
        let installs = self.snapshot();
        log.record(FrontendEvent::PlaneInstallsChanged { installs }, None);
    }

    /// Start an explicit user-triggered one-click CLI install for `plane_id`.
    ///
    /// Strictly refuses execution when `local_only` is `true` and deduplicates
    /// concurrent clicks for the same `plane_id`.
    pub fn start_install<F>(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        plane_id: &PlaneId,
        target_root: PathBuf,
        use_custom_root: bool,
        local_only: bool,
        on_installed: F,
    ) -> Result<(), ProtocolErrorDto>
    where
        F: FnOnce(PlaneId, PathBuf) + Send + 'static,
    {
        if local_only {
            return Err(ProtocolErrorDto::new(
                "local_only_mode",
                "One-click CLI install is disabled in Local-only privacy mode.",
                false,
            ));
        }

        if !target_root.is_absolute() {
            return Err(ProtocolErrorDto::new(
                "invalid_install_dir",
                "Install directory must be an absolute path.",
                false,
            ));
        }

        let npm_path = find_executable(&["npm"], &[]);
        let plan = build_install_plan(plane_id, &target_root, use_custom_root, npm_path)?;

        {
            let mut active = self.in_flight.lock().unwrap_or_else(|p| p.into_inner());
            if !active.insert(plane_id.clone()) {
                return Ok(());
            }
        }

        // Snapshot which default binary paths existed *before* running the official script
        // so we only delete a leftover default copy if this install created it cleanly.
        let preexisting_defaults: BTreeSet<PathBuf> = plan
            .default_candidates
            .iter()
            .filter(|p| p.exists())
            .cloned()
            .collect();

        {
            let mut map = self.states.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(
                plane_id.clone(),
                PlaneInstallState::Installing {
                    message: format!("Installing {}…", plan.display_name),
                },
            );
        }
        self.emit_snapshot(&log);

        let installer = Arc::clone(self);
        let in_flight = Arc::clone(&self.in_flight);
        let timeout = self.timeout;
        let pid = plane_id.clone();

        crate::async_rt::spawn(async move {
            struct ClaimGuard {
                in_flight: Arc<Mutex<BTreeSet<PlaneId>>>,
                pid: PlaneId,
            }
            impl Drop for ClaimGuard {
                fn drop(&mut self) {
                    self.in_flight
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&self.pid);
                }
            }
            let _guard = ClaimGuard {
                in_flight,
                pid: pid.clone(),
            };

            if let Err(err) = std::fs::create_dir_all(&plan.target_dir) {
                let mut map = installer.states.lock().unwrap_or_else(|p| p.into_inner());
                map.insert(
                    pid,
                    PlaneInstallState::Failed {
                        error: format!(
                            "Could not create install directory {}: {err}",
                            plan.target_dir.display()
                        ),
                        output_snippet: None,
                    },
                );
                drop(map);
                installer.emit_snapshot(&log);
                return;
            }

            let cwd = plan.target_dir.clone();
            let result = run_bounded_cli_probe(
                &plan.program,
                &plan.args,
                &cwd,
                &[],
                timeout,
                MAX_INSTALL_OUTPUT_BYTES,
            )
            .await;

            let next_state = match result {
                Ok(out) if out.timed_out => PlaneInstallState::Failed {
                    error: format!(
                        "{} install timed out after {}s.",
                        plan.display_name,
                        timeout.as_secs()
                    ),
                    output_snippet: sanitize_output_snippet(&out.stdout, &out.stderr),
                },
                Ok(out) if out.success => {
                    let snippet = sanitize_output_snippet(&out.stdout, &out.stderr);
                    if let Some(ref prefix) = plan.npm_prefix_dir {
                        match resolve_npm_prefix_executable(prefix, &plan.bin_name) {
                            Some(exe) => {
                                let clean = skarn_fs::strip_verbatim_path(&exe);
                                on_installed(pid.clone(), clean.clone());
                                PlaneInstallState::Installed {
                                    resolved_path: clean.to_string_lossy().into_owned(),
                                }
                            }
                            None => PlaneInstallState::Failed {
                                error: format!(
                                    "{} install finished, but the executable was not found in {}.",
                                    plan.display_name,
                                    prefix.display()
                                ),
                                output_snippet: snippet,
                            },
                        }
                    } else {
                        let located = plan
                            .default_candidates
                            .iter()
                            .find(|p| is_runnable_file(p))
                            .cloned()
                            .or_else(|| find_executable(&[plan.bin_name.as_str()], &[]));
                        match (located, plan.relocate_to) {
                            (Some(src), Some(dest)) if src != dest => {
                                let remove_src = !preexisting_defaults.contains(&src);
                                match relocate_binary_atomic(&src, &dest, remove_src) {
                                    Ok(()) => {
                                        let clean = skarn_fs::strip_verbatim_path(&dest);
                                        on_installed(pid.clone(), clean.clone());
                                        PlaneInstallState::Installed {
                                            resolved_path: clean.to_string_lossy().into_owned(),
                                        }
                                    }
                                    Err(err) => PlaneInstallState::Failed {
                                        error: format!(
                                            "{} installed to {} but failed to move into {}: {err}",
                                            plan.display_name,
                                            src.display(),
                                            dest.display()
                                        ),
                                        output_snippet: snippet,
                                    },
                                }
                            }
                            (Some(exe), _) => {
                                let clean = skarn_fs::strip_verbatim_path(&exe);
                                on_installed(pid.clone(), clean.clone());
                                PlaneInstallState::Installed {
                                    resolved_path: clean.to_string_lossy().into_owned(),
                                }
                            }
                            (None, _) => {
                                let hint = if pid.as_str() == skarn_protocol::CLAUDE_AGENT_PLANE_ID
                                {
                                    " Install Node.js/npm to install into a custom folder, or run the manual installer."
                                } else {
                                    ""
                                };
                                PlaneInstallState::Failed {
                                    error: format!(
                                        "{} installer finished, but `{}` was not detected.{hint}",
                                        plan.display_name, plan.bin_name
                                    ),
                                    output_snippet: snippet,
                                }
                            }
                        }
                    }
                }
                Ok(out) => {
                    let snippet = sanitize_output_snippet(&out.stdout, &out.stderr);
                    let error =
                        concise_install_error(plan.display_name, out.exit_code, snippet.as_deref());
                    PlaneInstallState::Failed {
                        error,
                        output_snippet: snippet,
                    }
                }
                Err(err) => PlaneInstallState::Failed {
                    error: format!("{} install failed to start: {err}", plan.display_name),
                    output_snippet: None,
                },
            };

            installer
                .states
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(pid, next_state);
            installer.emit_snapshot(&log);
        });

        Ok(())
    }

    /// Remove an installed external plane CLI strictly according to [`plan_plane_uninstall`].
    ///
    /// Allowed even when `local_only == true` (deleting local files is completely offline).
    /// Rejects planes with an active streaming turn (`session_busy`) and closes idle
    /// subprocesses before deleting so Windows releases executable file locks.
    #[allow(clippy::too_many_arguments)]
    pub fn start_uninstall<F>(
        self: &Arc<Self>,
        engine: &Arc<crate::sessions::SessionEngine>,
        log: Arc<EventLog>,
        plane_id: &PlaneId,
        resolved_exe: &Path,
        custom_install_root: Option<PathBuf>,
        on_uninstalled: F,
    ) -> Result<(), ProtocolErrorDto>
    where
        F: FnOnce(PlaneId) + Send + 'static,
    {
        let display_name = managed_plane_display_name(plane_id);
        let npm_path = find_executable(&["npm"], &[]);
        let target = plan_plane_uninstall(
            plane_id,
            resolved_exe,
            custom_install_root.as_deref(),
            npm_path,
        )
        .map_err(|msg| ProtocolErrorDto::new("unsafe_uninstall_target", msg, false))?;

        let claimed = engine.try_claim_plane_update(plane_id)?;
        if !claimed {
            return Err(ProtocolErrorDto::new(
                "plane_busy",
                format!("{display_name} is busy. Wait for the current operation to finish."),
                false,
            ));
        }

        {
            let mut active = self.in_flight.lock().unwrap_or_else(|p| p.into_inner());
            if !active.insert(plane_id.clone()) {
                engine.planes().finish_plane_update(plane_id);
                return Ok(());
            }
        }

        {
            let mut map = self.states.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(
                plane_id.clone(),
                PlaneInstallState::Uninstalling {
                    message: format!("Uninstalling {display_name}…"),
                },
            );
        }
        self.emit_snapshot(&log);

        let installer = Arc::clone(self);
        let in_flight = Arc::clone(&self.in_flight);
        let engine_for_task = Arc::clone(engine);
        let timeout = self.timeout;
        let pid = plane_id.clone();

        crate::async_rt::spawn(async move {
            struct ClaimGuard {
                in_flight: Arc<Mutex<BTreeSet<PlaneId>>>,
                engine: Arc<crate::sessions::SessionEngine>,
                pid: PlaneId,
            }
            impl Drop for ClaimGuard {
                fn drop(&mut self) {
                    self.in_flight
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&self.pid);
                    self.engine.planes().finish_plane_update(&self.pid);
                }
            }
            let _guard = ClaimGuard {
                in_flight,
                engine: Arc::clone(&engine_for_task),
                pid: pid.clone(),
            };

            // Release any Windows file locks held by idle persistent subprocesses.
            engine_for_task.planes().close_all_sessions_for(&pid).await;

            let removal_res: Result<(), (String, Option<String>)> = match target {
                UninstallTarget::RemoveDirectory(dir) => match validate_safe_uninstall_dir(&dir) {
                    Ok(safe_dir) => tokio::task::spawn_blocking(move || {
                        if safe_dir.exists() {
                            std::fs::remove_dir_all(&safe_dir).map_err(|err| {
                                (
                                    format!(
                                        "Could not remove {}: {err}",
                                        skarn_fs::display_path(&safe_dir)
                                    ),
                                    None,
                                )
                            })
                        } else {
                            Ok(())
                        }
                    })
                    .await
                    .unwrap_or_else(|err| Err((format!("Uninstall task failed: {err}"), None))),
                    Err(msg) => Err((msg, None)),
                },
                UninstallTarget::RemoveExecutable {
                    exe,
                    prune_empty_parent,
                } => match validate_safe_uninstall_file(&exe) {
                    Ok(safe_exe) => tokio::task::spawn_blocking(move || {
                        if safe_exe.exists() {
                            std::fs::remove_file(&safe_exe).map_err(|err| {
                                (
                                    format!(
                                        "Could not remove {}: {err}",
                                        skarn_fs::display_path(&safe_exe)
                                    ),
                                    None,
                                )
                            })?;
                        }
                        if let Some(parent) = prune_empty_parent {
                            if validate_safe_uninstall_dir(&parent).is_ok() {
                                let _ = std::fs::remove_dir(&parent);
                            }
                        }
                        Ok(())
                    })
                    .await
                    .unwrap_or_else(|err| Err((format!("Uninstall task failed: {err}"), None))),
                    Err(msg) => Err((msg, None)),
                },
                UninstallTarget::GlobalNpmPackage { npm, package_name } => {
                    let args = vec![
                        "uninstall".to_owned(),
                        "-g".to_owned(),
                        package_name.clone(),
                    ];
                    let cwd = std::env::temp_dir();
                    match run_bounded_cli_probe(
                        &npm,
                        &args,
                        &cwd,
                        &[],
                        timeout,
                        MAX_INSTALL_OUTPUT_BYTES,
                    )
                    .await
                    {
                        Ok(out) if out.timed_out => Err((
                            format!(
                                "{display_name} uninstall timed out after {}s.",
                                timeout.as_secs()
                            ),
                            sanitize_output_snippet(&out.stdout, &out.stderr),
                        )),
                        Ok(out) if out.success => Ok(()),
                        Ok(out) => {
                            let snippet = sanitize_output_snippet(&out.stdout, &out.stderr);
                            let err = concise_install_error(
                                display_name,
                                out.exit_code,
                                snippet.as_deref(),
                            )
                            .replace("install failed", "uninstall failed");
                            Err((err, snippet))
                        }
                        Err(err) => Err((
                            format!("{display_name} uninstall failed to start: {err}"),
                            None,
                        )),
                    }
                }
            };

            match removal_res {
                Ok(()) => {
                    on_uninstalled(pid.clone());
                    installer
                        .states
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&pid);
                }
                Err((error, output_snippet)) => {
                    installer
                        .states
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(
                            pid,
                            PlaneInstallState::Failed {
                                error,
                                output_snippet,
                            },
                        );
                }
            }
            installer.emit_snapshot(&log);
        });

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_target_dir_plans_for_all_four_planes() {
        let root = if cfg!(windows) {
            PathBuf::from(r"X:\skarn-tools")
        } else {
            PathBuf::from("/opt/skarn-tools")
        };
        let fake_npm = if cfg!(windows) {
            PathBuf::from(r"C:\Program Files\nodejs\npm.cmd")
        } else {
            PathBuf::from("/usr/bin/npm")
        };

        // Antigravity: official script + atomic relocate into <root>/agy/agy[.exe]
        let agy = build_install_plan(
            &PlaneId::antigravity_acp(),
            &root,
            true,
            Some(fake_npm.clone()),
        )
        .expect("agy plan");
        assert!(agy.npm_prefix_dir.is_none());
        let expected_agy = if cfg!(windows) {
            root.join("agy").join("agy.exe")
        } else {
            root.join("agy").join("agy")
        };
        assert_eq!(agy.relocate_to, Some(expected_agy));

        // Claude Agent with npm + custom root: npm --prefix <root>/claude @anthropic-ai/claude-code
        let claude = build_install_plan(
            &PlaneId::claude_agent_cli(),
            &root,
            true,
            Some(fake_npm.clone()),
        )
        .expect("claude npm plan");
        assert_eq!(claude.npm_prefix_dir, Some(root.join("claude")));
        assert!(claude.args.contains(&"--prefix".to_owned()));
        assert!(claude.args.contains(&CLAUDE_NPM_PACKAGE.to_owned()));

        // Claude Agent without npm + custom root: falls back to official installer + relocate
        let claude_no_npm = build_install_plan(&PlaneId::claude_agent_cli(), &root, true, None)
            .expect("claude fallback plan");
        assert!(claude_no_npm.npm_prefix_dir.is_none());
        assert!(claude_no_npm.relocate_to.is_some());

        // Codex with npm: npm --prefix <root>/codex @openai/codex
        let codex = build_install_plan(
            &PlaneId::codex_app_server(),
            &root,
            true,
            Some(fake_npm.clone()),
        )
        .expect("codex plan");
        assert_eq!(codex.npm_prefix_dir, Some(root.join("codex")));
        assert!(codex.args.contains(&CODEX_NPM_PACKAGE.to_owned()));

        // Codex without npm: honest missing_npm error
        let err = build_install_plan(&PlaneId::codex_app_server(), &root, true, None)
            .expect_err("codex without npm must fail");
        assert_eq!(err.code, "missing_npm");

        // Gemini CLI with npm: npm --prefix <root>/gemini @google/gemini-cli
        let gemini = build_install_plan(&PlaneId::gemini_cli_acp(), &root, true, Some(fake_npm))
            .expect("gemini plan");
        assert_eq!(gemini.npm_prefix_dir, Some(root.join("gemini")));
        assert!(gemini.args.contains(&GEMINI_NPM_PACKAGE.to_owned()));

        // Gemini without npm: honest missing_npm error
        let err = build_install_plan(&PlaneId::gemini_cli_acp(), &root, true, None)
            .expect_err("gemini without npm must fail");
        assert_eq!(err.code, "missing_npm");
    }

    #[test]
    fn npm_prefix_detection_and_resolution_handle_custom_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let prefix = tmp.path().join("codex");
        let pkg = prefix
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("package.json");
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&pkg, r#"{"name":"@openai/codex"}"#).unwrap();

        let bin_dir = prefix.join("node_modules").join(".bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        #[cfg(windows)]
        let shim = bin_dir.join("codex.cmd");
        #[cfg(not(windows))]
        let shim = bin_dir.join("codex");
        std::fs::write(&shim, "#!/bin/sh\necho ok\n").unwrap();
        #[cfg(unix)]
        ensure_executable_mode(&shim);

        assert_eq!(
            resolve_npm_prefix_executable(&prefix, "codex"),
            Some(shim.clone())
        );
        assert_eq!(
            detect_npm_prefix_root(&shim, CODEX_NPM_PACKAGE),
            Some(prefix)
        );
    }

    #[test]
    fn relocate_binary_atomic_moves_when_requested_and_preserves_when_false() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let src = tmp.path().join("default").join("agy");
        let dest = tmp.path().join("custom").join("agy").join("agy");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"fake-agy-binary").unwrap();

        // Keep source when remove_src == false (preexisting default binary).
        relocate_binary_atomic(&src, &dest, false).expect("copy relocate");
        assert!(src.is_file());
        assert!(dest.is_file());
        assert_eq!(std::fs::read(&dest).unwrap(), b"fake-agy-binary");

        // Remove source when remove_src == true (we created it during this install).
        let dest2 = tmp.path().join("custom2").join("agy").join("agy");
        relocate_binary_atomic(&src, &dest2, true).expect("move relocate");
        assert!(!src.exists());
        assert!(dest2.is_file());
        assert_eq!(std::fs::read(&dest2).unwrap(), b"fake-agy-binary");
    }

    #[test]
    fn login_command_quotes_paths_with_spaces_and_uses_isolated_antigravity_profile() {
        let path = if cfg!(windows) {
            PathBuf::from(r"X:\My Tools\agy\agy.exe")
        } else {
            PathBuf::from("/opt/my tools/agy/agy")
        };
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());

        let agy_ps = format_login_command_powershell(
            &PlaneId::antigravity_acp(),
            &path,
            Some(&profile),
            false,
        )
        .unwrap();
        assert!(agy_ps.contains("$env:AGY_CLI_FORCE_FILE_TOKEN_STORAGE='1'"));
        assert!(agy_ps.contains("$env:AGY_ACP_FORCE_FILE_TOKEN_STORAGE='1'"));
        assert!(agy_ps.contains("$env:AGY_ACP_FORCE_FILE_STORAGE='1'"));
        assert!(agy_ps.contains("$env:GEMINI_HOME="));
        assert!(agy_ps.contains("acp --gemini-dir"));
        assert!(agy_ps.contains("--app-data-dir app-data"));
        assert!(agy_ps.ends_with("--login"));

        let agy_ps_fallback = format_login_command_powershell(
            &PlaneId::antigravity_acp(),
            &path,
            Some(&profile),
            true,
        )
        .unwrap();
        assert!(agy_ps_fallback.contains("$env:AGY_CLI_FORCE_FILE_TOKEN_STORAGE='1'"));
        assert!(agy_ps_fallback.contains("$env:GEMINI_HOME="));
        assert!(agy_ps_fallback.ends_with("login --no-browser"));

        let agy_posix =
            format_login_command_posix(&PlaneId::antigravity_acp(), &path, Some(&profile), false)
                .unwrap();
        assert!(agy_posix.starts_with(
            "AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 AGY_ACP_FORCE_FILE_TOKEN_STORAGE=1 AGY_ACP_FORCE_FILE_STORAGE=1 GEMINI_HOME="
        ));
        assert!(agy_posix.contains("acp --gemini-dir"));
        assert!(agy_posix.contains("--app-data-dir app-data"));
        assert!(agy_posix.ends_with("--login"));

        let agy_posix_fallback =
            format_login_command_posix(&PlaneId::antigravity_acp(), &path, Some(&profile), true)
                .unwrap();
        assert!(agy_posix_fallback.contains("AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1"));
        assert!(agy_posix_fallback.ends_with("login --no-browser"));

        let claude = build_plane_login_command(&PlaneId::claude_agent_cli(), &path).unwrap();
        assert!(claude.contains("auth login"));

        let codex = build_plane_login_command(&PlaneId::codex_app_server(), &path).unwrap();
        assert!(codex.contains("login"));

        let gemini = build_plane_login_command(&PlaneId::gemini_cli_acp(), &path).unwrap();
        assert!(!gemini.contains("login"));
    }

    #[test]
    fn uninstall_guardrails_refuse_protected_roots_and_remove_dedicated_targets() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // Protected roots must always be refused.
        for bad in [
            if cfg!(windows) {
                PathBuf::from(r"C:\")
            } else {
                PathBuf::from("/")
            },
            if cfg!(windows) {
                PathBuf::from(r"X:\")
            } else {
                PathBuf::from("/usr")
            },
            if cfg!(windows) {
                PathBuf::from(r"C:\Windows")
            } else {
                PathBuf::from("/usr/local")
            },
            if cfg!(windows) {
                PathBuf::from(r"C:\Program Files")
            } else {
                PathBuf::from("/bin")
            },
            tmp.path().join("bin"),
            tmp.path().join("tools"),
            tmp.path().join("skarn-tools"),
        ] {
            assert!(
                validate_safe_uninstall_dir(&bad).is_err(),
                "expected protected dir refusal for {}",
                bad.display()
            );
        }
        if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
            let home = PathBuf::from(home);
            assert!(validate_safe_uninstall_dir(&home).is_err());
            assert!(validate_safe_uninstall_dir(&home.join(".local").join("bin")).is_err());
        }

        // Dedicated custom install root folder for Antigravity is removed recursively.
        let custom_root = tmp.path().join("custom-root");
        let agy_dir = custom_root.join("agy");
        let agy_exe = agy_dir.join(if cfg!(windows) { "agy.exe" } else { "agy" });
        std::fs::create_dir_all(&agy_dir).unwrap();
        std::fs::write(&agy_exe, b"bin").unwrap();
        let target = plan_plane_uninstall(
            &PlaneId::antigravity_acp(),
            &agy_exe,
            Some(&custom_root),
            None,
        )
        .expect("plan custom dir uninstall");
        assert!(matches!(target, UninstallTarget::RemoveDirectory(ref p) if p.ends_with("agy")));

        // Standalone vendor binary under shared `bin/` removes ONLY the executable, never `bin/`.
        let shared_bin = tmp.path().join("agy-vendor").join("bin");
        let vendor_exe = shared_bin.join(if cfg!(windows) { "agy.exe" } else { "agy" });
        std::fs::create_dir_all(&shared_bin).unwrap();
        std::fs::write(&vendor_exe, b"bin").unwrap();
        let target =
            plan_plane_uninstall(&PlaneId::antigravity_acp(), &vendor_exe, None, None).unwrap();
        assert_eq!(
            target,
            UninstallTarget::RemoveExecutable {
                exe: vendor_exe,
                prune_empty_parent: None,
            }
        );

        // Dedicated local npm `--prefix` folder removes the plane prefix directory.
        let codex_prefix = tmp.path().join("codex");
        let pkg = codex_prefix
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("package.json");
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&pkg, r#"{"name":"@openai/codex"}"#).unwrap();
        let shim_dir = codex_prefix.join("node_modules").join(".bin");
        std::fs::create_dir_all(&shim_dir).unwrap();
        let shim = shim_dir.join(if cfg!(windows) { "codex.cmd" } else { "codex" });
        std::fs::write(&shim, "echo ok").unwrap();
        let target = plan_plane_uninstall(&PlaneId::codex_app_server(), &shim, None, None).unwrap();
        assert!(matches!(target, UninstallTarget::RemoveDirectory(ref p) if p.ends_with("codex")));

        // Shared global npm prefix uses `npm uninstall -g`.
        let shared_npm = tmp.path().join("npm");
        let global_pkg = shared_npm
            .join("node_modules")
            .join("@google")
            .join("gemini-cli")
            .join("package.json");
        std::fs::create_dir_all(global_pkg.parent().unwrap()).unwrap();
        std::fs::write(&global_pkg, r#"{"name":"@google/gemini-cli"}"#).unwrap();
        let global_shim = shared_npm.join(if cfg!(windows) {
            "gemini.cmd"
        } else {
            "gemini"
        });
        std::fs::write(&global_shim, "echo ok").unwrap();
        let fake_npm = tmp.path().join("npm-bin");
        std::fs::write(&fake_npm, "npm").unwrap();
        let target = plan_plane_uninstall(
            &PlaneId::gemini_cli_acp(),
            &global_shim,
            None,
            Some(fake_npm.clone()),
        )
        .unwrap();
        assert_eq!(
            target,
            UninstallTarget::GlobalNpmPackage {
                npm: fake_npm,
                package_name: GEMINI_NPM_PACKAGE.to_owned(),
            }
        );
    }

    #[test]
    fn local_only_mode_refuses_install_immediately() {
        let installer = Arc::new(PlaneInstaller::new());
        let log = Arc::new(EventLog::new(
            skarn_protocol::CoreInstanceId::new("test-core").unwrap(),
        ));
        let tmp = tempfile::tempdir().expect("tempdir");
        let err = installer
            .start_install(
                log,
                &PlaneId::codex_app_server(),
                tmp.path().to_path_buf(),
                true,
                true,
                |_, _| {},
            )
            .expect_err("local_only must refuse install");
        assert_eq!(err.code, "local_only_mode");
    }

    #[test]
    fn uninstall_command_removes_custom_dir_even_in_local_only_and_clears_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = crate::SkarnRuntime::from_settings_path(dir.path().join("settings.json"));
        let core_id = rt.bootstrap().core_instance_id;
        let custom_root = dir.path().join("skarn-tools");
        let agy_dir = custom_root.join("agy");
        let agy_exe = agy_dir.join(if cfg!(windows) { "agy.exe" } else { "agy" });
        std::fs::create_dir_all(&agy_dir).unwrap();
        std::fs::write(&agy_exe, b"fake-agy").unwrap();
        ensure_executable_mode(&agy_exe);

        let make_env = |id: &str, payload| skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: Some(core_id.clone()),
            request_id: skarn_protocol::RequestId::new(id).unwrap(),
            session_id: None,
            payload,
        };

        rt.dispatch_result(make_env(
            "req-setup-uninstall",
            skarn_protocol::FrontendCommand::SettingsUpdate {
                patch: skarn_protocol::SettingsPatchDto {
                    local_only: Some(true),
                    plane_install_root: Some(skarn_fs::display_path(&custom_root)),
                    plane_binaries: Some(skarn_protocol::PlaneBinaryOverridesDto {
                        antigravity: Some(skarn_fs::display_path(&agy_exe)),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            },
        ))
        .expect("configure local_only + custom agy");

        // Seed discovery cache to prove uninstall clears it.
        rt.plane_updater().discovery_cache().replace(
            &PlaneId::antigravity_acp(),
            skarn_protocol::PlaneAuthState::Authenticated,
            Some("alice@example.com".to_owned()),
            Vec::new(),
            Some("Loaded 8 models".to_owned()),
        );

        let mut rx = rt.subscribe();
        rt.dispatch_result(make_env(
            "req-uninstall-agy",
            skarn_protocol::FrontendCommand::UninstallPlaneCli {
                plane_id: PlaneId::antigravity_acp(),
            },
        ))
        .expect("uninstall must be allowed in local_only mode");

        // Wait for directory removal, discovery cache clearing, override clearing,
        // and install-state removal (the callback clears discovery before updating
        // `settings_view`, and `installer.states.remove` runs right after).
        crate::async_rt::block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if !agy_dir.exists()
                        && rt
                            .plane_updater()
                            .cached_discovery(&PlaneId::antigravity_acp())
                            .is_none()
                        && rt.bootstrap().settings.plane_binaries.antigravity.is_none()
                        && !rt
                            .plane_installs_map()
                            .contains_key(&PlaneId::antigravity_acp())
                    {
                        break;
                    }
                    let _ = tokio::time::timeout(Duration::from_millis(50), rx.recv()).await;
                }
            })
            .await
            .expect(
                "uninstall should remove custom dir, clear discovery cache, clear override, and clear install state",
            );
        });

        assert!(
            rt.bootstrap().settings.plane_binaries.antigravity.is_none(),
            "uninstall must clear plane_binaries override"
        );
        assert!(!rt
            .plane_installs_map()
            .contains_key(&PlaneId::antigravity_acp()));
    }

    #[test]
    fn oauth_url_extraction_handles_ansi_indent_prompt_hint_and_rejects_bad_urls() {
        // Exact format observed from live `agy acp --login`.
        let observed = "  https://accounts.google.com/o/oauth2/auth?access_type=offline&client_id=abc&code_challenge=xyz&state=s1";
        assert_eq!(
            extract_oauth_url_from_line(observed, false),
            Some(observed.trim().to_owned())
        );

        // Prompt line followed by non-google HTTPS URL.
        assert!(line_hints_oauth_prompt(
            "\x1b[1mOpen this link in a browser to log in with Google:\x1b[0m"
        ));
        assert_eq!(
            extract_oauth_url_from_line(
                "  \x1b[34mhttps://example.test/oauth?state=123\x1b[0m",
                true
            ),
            Some("https://example.test/oauth?state=123".to_owned())
        );

        // Same-line prompt hint + URL with trailing punctuation.
        assert_eq!(
            extract_oauth_url_from_line("Open this link: (https://example.test/login).", false),
            Some("https://example.test/login".to_owned())
        );

        // Reject HTTP (non-HTTPS) and unrelated HTTPS without prompt hint.
        assert_eq!(
            extract_oauth_url_from_line("http://accounts.google.com/o/oauth2/auth", true),
            None
        );
        assert_eq!(
            extract_oauth_url_from_line("https://example.test/unrelated", false),
            None
        );
    }

    fn wait_for_login_flow<F>(
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        mut pred: F,
        timeout: Duration,
    ) -> PlaneLoginFlowState
    where
        F: FnMut(&PlaneLoginFlowState) -> bool,
    {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let flow = updater
                .snapshot()
                .get(&PlaneId::antigravity_acp())
                .and_then(|u| u.login_flow.clone())
                .unwrap_or_default();
            if pred(&flow) {
                return flow;
            }
            if std::time::Instant::now() >= deadline {
                panic!("timed out waiting for login_flow transition; last state={flow:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn write_fake_login_binary(dir: &Path, name: &str, mode: &str) -> PathBuf {
        #[cfg(unix)]
        {
            let path = dir.join(name);
            let script = match mode {
                "ok" => {
                    r#"#!/bin/sh
if [ "$1" = "acp" ] && [ "$6" = "--login" ]; then
  echo "Open this link in a browser to log in with Google:"
  echo ""
  echo "  https://accounts.google.com/o/oauth2/auth?client_id=test&state=abc123"
  echo ""
  echo "Then paste the authorization code:"
  IFS= read -r code || exit 2
  if [ "$code" != "VALID_CODE_42" ]; then
    echo "invalid code $code for user@example.com Bearer tok_secret_99999" >&2
    exit 1
  fi
  exit 0
fi
if [ "$1" = "acp" ]; then
  IFS= read -r _init || exit 2
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
  IFS= read -r _new || exit 3
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"},{"modelId":"gemini-helium-medium","name":"Gemini Helium (Medium)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Plan"}}}}}'
  IFS= read -r _close || true
  exit 0
fi
exit 1
"#
                }
                "auto_ok" => {
                    r#"#!/bin/sh
if [ "$1" = "acp" ] && [ "$6" = "--login" ]; then
  exit 0
fi
if [ "$1" = "acp" ]; then
  IFS= read -r _init || exit 2
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
  IFS= read -r _new || exit 3
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-low","name":"Gemini Hydrogen (Low)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Plan"}}}}}'
  IFS= read -r _close || true
  exit 0
fi
exit 1
"#
                }
                "no_url" => {
                    r#"#!/bin/sh
sleep 10
exit 1
"#
                }
                "hang_after_url" => {
                    r#"#!/bin/sh
echo "Open this link in a browser to log in with Google:"
echo "  https://accounts.google.com/o/oauth2/auth?client_id=test&state=hang"
sleep 10
exit 0
"#
                }
                _ => panic!("unknown mode"),
            };
            std::fs::write(&path, script).expect("write unix fake login script");
            ensure_executable_mode(&path);
            path
        }
        #[cfg(windows)]
        {
            let ps_path = dir.join(format!("{name}.ps1"));
            let cmd_path = dir.join(format!("{name}.cmd"));
            let ps_body = match mode {
                "ok" => {
                    r#"
if ($args.Count -ge 6 -and $args[0] -eq 'acp' -and $args[5] -eq '--login') {
  [Console]::Out.WriteLine('Open this link in a browser to log in with Google:')
  [Console]::Out.WriteLine('')
  [Console]::Out.WriteLine('  https://accounts.google.com/o/oauth2/auth?client_id=test&state=abc123')
  [Console]::Out.WriteLine('')
  [Console]::Out.WriteLine('Then paste the authorization code:')
  [Console]::Out.Flush()
  $code = [Console]::In.ReadLine()
  if ($code -ne 'VALID_CODE_42') {
    [Console]::Error.WriteLine("invalid code $code for user@example.com Bearer tok_secret_99999")
    exit 1
  }
  exit 0
}
if ($args.Count -ge 1 -and $args[0] -eq 'acp') {
  $null = [Console]::In.ReadLine()
  [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
  [Console]::Out.Flush()
  $null = [Console]::In.ReadLine()
  [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"},{"modelId":"gemini-helium-medium","name":"Gemini Helium (Medium)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Plan"}}}}}')
  [Console]::Out.Flush()
  $null = [Console]::In.ReadLine()
  exit 0
}
exit 1
"#
                }
                "auto_ok" => {
                    r#"
if ($args.Count -ge 6 -and $args[0] -eq 'acp' -and $args[5] -eq '--login') {
  exit 0
}
if ($args.Count -ge 1 -and $args[0] -eq 'acp') {
  $null = [Console]::In.ReadLine()
  [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
  [Console]::Out.Flush()
  $null = [Console]::In.ReadLine()
  [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-low","name":"Gemini Hydrogen (Low)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Plan"}}}}}')
  [Console]::Out.Flush()
  $null = [Console]::In.ReadLine()
  exit 0
}
exit 1
"#
                }
                "no_url" => {
                    r#"
Start-Sleep -Seconds 10
exit 1
"#
                }
                "hang_after_url" => {
                    r#"
[Console]::Out.WriteLine('Open this link in a browser to log in with Google:')
[Console]::Out.WriteLine('  https://accounts.google.com/o/oauth2/auth?client_id=test&state=hang')
[Console]::Out.Flush()
Start-Sleep -Seconds 10
exit 0
"#
                }
                _ => panic!("unknown mode"),
            };
            std::fs::write(&ps_path, ps_body).expect("write ps1 fake login script");
            let cmd_body = format!(
                "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                ps_path.display()
            );
            std::fs::write(&cmd_path, cmd_body).expect("write cmd shim");
            cmd_path
        }
    }

    #[test]
    fn piped_oauth_controller_lifecycle_empty_submit_complete_cancel_error_and_timeout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());
        let updater = Arc::new(crate::plane_updater::PlaneUpdater::new());
        updater.set_app_data_dir(tmp.path().to_path_buf());
        let log = Arc::new(EventLog::new(
            skarn_protocol::CoreInstanceId::new("test-login").unwrap(),
        ));
        let controller = Arc::new(PlaneLoginController::with_timeouts(PlaneLoginTimeouts {
            url_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(5),
            verify_timeout: Duration::from_secs(5),
            probe_timeout: Duration::from_secs(5),
        }));
        let pid = PlaneId::antigravity_acp();
        let fake_ok = write_fake_login_binary(tmp.path(), "agy-ok", "ok");

        // 1. Happy path: Starting -> AwaitingCode -> empty rejected keeping AwaitingCode -> valid code -> Idle + probe.
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_ok.clone(),
                profile.clone(),
                false,
            )
            .expect("start login");
        let flow = wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::AwaitingCode { .. }),
            Duration::from_secs(5),
        );
        let auth_url = match flow {
            PlaneLoginFlowState::AwaitingCode { auth_url, .. } => auth_url,
            other => panic!("expected AwaitingCode, got {other:?}"),
        };
        assert!(auth_url.starts_with("https://accounts.google.com/o/oauth2/auth"));

        let err = controller
            .submit_code(&updater, &log, &pid, "   \t ")
            .expect_err("empty code must be rejected");
        assert_eq!(err.code, "empty_login_code");
        let still_awaiting = updater
            .snapshot()
            .get(&pid)
            .and_then(|u| u.login_flow.clone())
            .expect("login_flow present");
        match still_awaiting {
            PlaneLoginFlowState::AwaitingCode {
                auth_url: kept,
                message,
            } => {
                assert_eq!(kept, auth_url);
                assert!(!message.is_empty());
            }
            other => panic!("expected AwaitingCode kept open, got {other:?}"),
        }

        controller
            .submit_code(&updater, &log, &pid, "  VALID_CODE_42  ")
            .expect("submit valid code");
        wait_for_login_flow(
            &updater,
            |f| *f == PlaneLoginFlowState::Idle,
            Duration::from_secs(8),
        );
        let info = updater.snapshot().get(&pid).cloned().expect("dto");
        assert_eq!(
            info.auth_state,
            skarn_protocol::PlaneAuthState::Authenticated
        );
        assert_eq!(info.account_label.as_deref(), Some("Example Pro Plan"));
        assert_eq!(info.available_models.len(), 2);
        assert_eq!(info.last_refresh_status.as_deref(), Some("Loaded 2 models"));

        // 2. Non-zero exit after invalid code: Failed with sanitized message (no code, email, or token).
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_ok.clone(),
                profile.clone(),
                false,
            )
            .expect("start second login");
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::AwaitingCode { .. }),
            Duration::from_secs(5),
        );
        controller
            .submit_code(&updater, &log, &pid, "BAD_SECRET_999")
            .expect("submit invalid code");
        let failed = wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::Failed { .. }),
            Duration::from_secs(5),
        );
        match failed {
            PlaneLoginFlowState::Failed { message } => {
                assert!(
                    !message.contains("BAD_SECRET_999"),
                    "leaked code: {message}"
                );
                assert!(
                    !message.contains("user@example.com"),
                    "leaked email: {message}"
                );
                assert!(
                    !message.contains("tok_secret_99999"),
                    "leaked token: {message}"
                );
                assert!(
                    message.contains("<email>"),
                    "expected email redaction: {message}"
                );
            }
            other => panic!("expected Failed, got {other:?}"),
        }

        // 3. Cancel resets to Idle cleanly.
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_ok,
                profile.clone(),
                false,
            )
            .expect("start cancelable login");
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::AwaitingCode { .. }),
            Duration::from_secs(5),
        );
        controller.cancel_login(&updater, &log, &pid);
        let after_cancel = updater
            .snapshot()
            .get(&pid)
            .and_then(|u| u.login_flow.clone());
        assert_eq!(after_cancel, Some(PlaneLoginFlowState::Idle));

        // 4. Exit 0 without needing a code still runs probe and resets to Idle.
        let fake_auto = write_fake_login_binary(tmp.path(), "agy-auto", "auto_ok");
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_auto,
                profile.clone(),
                false,
            )
            .expect("start auto login");
        wait_for_login_flow(
            &updater,
            |f| *f == PlaneLoginFlowState::Idle,
            Duration::from_secs(8),
        );
        let auto_info = updater.snapshot().get(&pid).cloned().expect("auto dto");
        assert_eq!(
            auto_info.last_refresh_status.as_deref(),
            Some("Loaded 1 model")
        );

        // 5. URL timeout transitions to Failed.
        controller.set_timeouts(PlaneLoginTimeouts {
            url_timeout: Duration::from_millis(350),
            idle_timeout: Duration::from_millis(350),
            verify_timeout: Duration::from_millis(350),
            probe_timeout: Duration::from_secs(5),
        });
        let fake_no_url = write_fake_login_binary(tmp.path(), "agy-nourl", "no_url");
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_no_url,
                profile.clone(),
                false,
            )
            .expect("start timeout login");
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::Failed { .. }),
            Duration::from_secs(5),
        );

        // 6. Idle timeout after AwaitingCode transitions to Failed.
        controller.set_timeouts(PlaneLoginTimeouts {
            url_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_millis(350),
            verify_timeout: Duration::from_secs(5),
            probe_timeout: Duration::from_secs(5),
        });
        let fake_hang = write_fake_login_binary(tmp.path(), "agy-hang", "hang_after_url");
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_hang,
                profile,
                false,
            )
            .expect("start idle timeout login");
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::AwaitingCode { .. }),
            Duration::from_secs(5),
        );
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::Failed { .. }),
            Duration::from_secs(5),
        );
    }
}
