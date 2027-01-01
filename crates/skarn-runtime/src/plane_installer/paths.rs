use std::path::{Path, PathBuf};
use std::time::Duration;

use skarn_protocol::PlaneId;

use crate::cli_process::is_runnable_file;

/// Hard wall-clock timeout for explicit user-triggered CLI installs (3 min).
pub const INSTALL_COMMAND_TIMEOUT: Duration = Duration::from_secs(180);

/// Maximum stdout/stderr bytes captured from an install command (64 KiB).
pub const MAX_INSTALL_OUTPUT_BYTES: usize = 64 * 1024;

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
pub(super) fn ensure_executable_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o755);
        let _ = std::fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
pub(super) fn ensure_executable_mode(_path: &Path) {}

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
