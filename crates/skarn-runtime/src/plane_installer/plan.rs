use std::path::{Path, PathBuf};

use skarn_protocol::{PlaneId, ProtocolErrorDto};

use crate::cli_process::{
    agy_fallback_paths, sanitize_diagnostic_text, user_local_cli_fallback_paths,
};

use super::paths::{
    bin_name_for_plane, managed_plane_display_name, plane_install_subdir, relocated_binary_path,
    ANTIGRAVITY_INSTALL_PS1_URL, ANTIGRAVITY_INSTALL_SH_URL, CLAUDE_INSTALL_PS1_URL,
    CLAUDE_INSTALL_SH_URL, CLAUDE_NPM_PACKAGE, CODEX_NPM_PACKAGE, GEMINI_NPM_PACKAGE,
};

/// Maximum characters included in an expandable failure output snippet.
const MAX_OUTPUT_SNIPPET_CHARS: usize = 1200;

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

pub(super) fn sanitize_output_snippet(stdout: &str, stderr: &str) -> Option<String> {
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

pub(super) fn concise_install_error(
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
