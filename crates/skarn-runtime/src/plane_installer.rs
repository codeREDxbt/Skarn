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
use std::sync::{Arc, Mutex};
use std::time::Duration;

use skarn_protocol::{FrontendEvent, PlaneId, PlaneInstallState, ProtocolErrorDto};

use crate::cli_process::{
    agy_fallback_paths, find_executable, is_runnable_file, run_bounded_cli_probe,
    sanitize_diagnostic_text, user_local_cli_fallback_paths,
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
pub fn build_plane_login_command(plane_id: &PlaneId, resolved_exe: &Path) -> Option<String> {
    let args: &[&str] = match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => &["login"],
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => &["auth", "login"],
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => &["login"],
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => &[],
        _ => return None,
    };
    format_login_command(resolved_exe, args)
}

/// Optional headless/terminal fallback login command for planes that expose an
/// alternate login entry point (e.g. `agy acp --login`).
pub fn build_plane_login_fallback_command(
    plane_id: &PlaneId,
    resolved_exe: &Path,
) -> Option<String> {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
            format_login_command(resolved_exe, &["acp", "--login"])
        }
        _ => None,
    }
}

fn format_login_command(resolved_exe: &Path, args: &[&str]) -> Option<String> {
    let clean = skarn_fs::strip_verbatim_path(resolved_exe);
    let path_str = clean.to_string_lossy();
    #[cfg(windows)]
    {
        let escaped = path_str.replace('\'', "''");
        if args.is_empty() {
            Some(format!("& '{escaped}'"))
        } else {
            Some(format!("& '{escaped}' {}", args.join(" ")))
        }
    }
    #[cfg(not(windows))]
    {
        let escaped = path_str.replace('\'', "'\\''");
        if args.is_empty() {
            Some(format!("'{escaped}'"))
        } else {
            Some(format!("'{escaped}' {}", args.join(" ")))
        }
    }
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
    fn login_command_quotes_paths_with_spaces_and_uses_exact_subcommands() {
        let path = if cfg!(windows) {
            PathBuf::from(r"X:\My Tools\agy\agy.exe")
        } else {
            PathBuf::from("/opt/my tools/agy/agy")
        };
        let agy = build_plane_login_command(&PlaneId::antigravity_acp(), &path).unwrap();
        assert!(agy.ends_with("login"));
        assert!(!agy.contains("acp --login"));
        assert!(agy.contains("My Tools") || agy.contains("my tools"));

        let agy_fallback =
            build_plane_login_fallback_command(&PlaneId::antigravity_acp(), &path).unwrap();
        assert!(agy_fallback.contains("acp --login"));

        let claude = build_plane_login_command(&PlaneId::claude_agent_cli(), &path).unwrap();
        assert!(claude.contains("auth login"));

        let codex = build_plane_login_command(&PlaneId::codex_app_server(), &path).unwrap();
        assert!(codex.contains("login"));

        let gemini = build_plane_login_command(&PlaneId::gemini_cli_acp(), &path).unwrap();
        assert!(!gemini.contains("login"));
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
}
