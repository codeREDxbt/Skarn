use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use skarn_protocol::PlaneId;

use crate::cli_process::{
    agy_fallback_paths, find_executable, resolve_override_executable, user_local_cli_fallback_paths,
};

use super::{
    ANTIGRAVITY_RELEASES_URL, CLAUDE_LATEST_URL, CODEX_NPM_LATEST_URL, GEMINI_MANUAL_UPDATE_CMD,
    GEMINI_NPM_LATEST_URL, METADATA_TIMEOUT, UPDATE_COMMAND_TIMEOUT, VERSION_PROBE_TIMEOUT,
};

/// Optional per-plane overrides for offline tests (zero real network / zero real CLIs).
#[derive(Clone, Debug, Default)]
pub struct PlaneCliOverride {
    pub executable: Option<PathBuf>,
    pub version_args: Option<Vec<String>>,
    pub update_program: Option<PathBuf>,
    pub update_args: Option<Vec<String>>,
    pub extra_env: Vec<(String, String)>,
    pub metadata_url: Option<String>,
    /// When `Some`, overrides npm-prefix detection for `gemini_cli_acp`.
    pub force_npm_managed: Option<bool>,
}

/// Injectable runtime configuration for [`super::PlaneUpdater`].
#[derive(Clone, Debug)]
pub struct PlaneUpdaterConfig {
    pub overrides: BTreeMap<PlaneId, PlaneCliOverride>,
    /// User-configured executable path overrides loaded from `settings.plane_binaries`.
    pub user_overrides: BTreeMap<PlaneId, String>,
    pub npm_override: Option<PathBuf>,
    pub allow_loopback_http: bool,
    pub probe_timeout: Duration,
    pub metadata_timeout: Duration,
    pub update_timeout: Duration,
    /// Optional override for isolated `agy acp` auth/model probe timeout (tests).
    pub acp_probe_timeout: Option<Duration>,
    /// When `true`, skips `PATH` discovery for non-overridden planes (hermetic tests).
    pub only_overridden_planes: bool,
}

impl Default for PlaneUpdaterConfig {
    fn default() -> Self {
        Self {
            overrides: BTreeMap::new(),
            user_overrides: BTreeMap::new(),
            npm_override: None,
            allow_loopback_http: false,
            probe_timeout: VERSION_PROBE_TIMEOUT,
            metadata_timeout: METADATA_TIMEOUT,
            update_timeout: UPDATE_COMMAND_TIMEOUT,
            acp_probe_timeout: None,
            only_overridden_planes: false,
        }
    }
}

impl PlaneUpdaterConfig {
    pub(super) fn metadata_url(&self, plane_id: &PlaneId) -> Option<String> {
        if let Some(url) = self
            .overrides
            .get(plane_id)
            .and_then(|o| o.metadata_url.as_ref())
        {
            return Some(url.clone());
        }
        let default_url = match plane_id.as_str() {
            skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => ANTIGRAVITY_RELEASES_URL,
            skarn_protocol::CODEX_APP_SERVER_PLANE_ID => CODEX_NPM_LATEST_URL,
            skarn_protocol::CLAUDE_AGENT_PLANE_ID => CLAUDE_LATEST_URL,
            skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => GEMINI_NPM_LATEST_URL,
            _ => return None,
        };
        Some(default_url.to_owned())
    }

    pub(super) fn resolve_executable(&self, plane_id: &PlaneId) -> Option<PathBuf> {
        if let Some(ov) = self.overrides.get(plane_id) {
            if let Some(ref path) = ov.executable {
                return path.is_file().then(|| path.clone());
            }
        }
        if let Some(raw) = self.user_overrides.get(plane_id) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                // Strict override: never silently fall back to a different binary.
                return resolve_override_executable(trimmed);
            }
        }
        if self.only_overridden_planes {
            return None;
        }
        match plane_id.as_str() {
            skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
                find_executable(&["agy"], &agy_fallback_paths())
            }
            skarn_protocol::CODEX_APP_SERVER_PLANE_ID => {
                find_executable(&["codex"], &user_local_cli_fallback_paths("codex"))
            }
            skarn_protocol::CLAUDE_AGENT_PLANE_ID => {
                find_executable(&["claude"], &user_local_cli_fallback_paths("claude"))
            }
            skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
                find_executable(&["gemini"], &user_local_cli_fallback_paths("gemini"))
            }
            _ => None,
        }
    }

    pub(super) fn resolve_npm(&self) -> Option<PathBuf> {
        if let Some(ref path) = self.npm_override {
            return path.is_file().then(|| path.clone());
        }
        if self.only_overridden_planes {
            return None;
        }
        find_executable(&["npm"], &[])
    }

    pub(super) fn version_args(&self, plane_id: &PlaneId) -> Vec<String> {
        if let Some(args) = self
            .overrides
            .get(plane_id)
            .and_then(|o| o.version_args.as_ref())
        {
            return args.clone();
        }
        vec!["--version".to_owned()]
    }

    pub(super) fn extra_env(&self, plane_id: &PlaneId) -> Vec<(String, String)> {
        self.overrides
            .get(plane_id)
            .map(|o| o.extra_env.clone())
            .unwrap_or_default()
    }

    pub(super) fn is_gemini_npm_updatable(&self, gemini_exe: &Path) -> bool {
        if let Some(forced) = self
            .overrides
            .get(&PlaneId::gemini_cli_acp())
            .and_then(|o| o.force_npm_managed)
        {
            return forced && self.resolve_npm().is_some();
        }
        is_npm_managed_gemini_binary(gemini_exe) && self.resolve_npm().is_some()
    }

    pub fn update_command(
        &self,
        plane_id: &PlaneId,
        cli_exe: &Path,
    ) -> Result<(PathBuf, Vec<String>), String> {
        self.update_command_with_install_root(plane_id, cli_exe, None)
    }

    /// Location-aware update command builder:
    /// - Local `npm --prefix <prefix>` installs update in place via
    ///   `npm install --prefix <prefix> --no-audit --no-fund <pkg>@latest`.
    /// - Relocated `agy` binaries living inside a custom `install_root` update
    ///   in place cleanly rather than leaving a duplicate copy on the default drive.
    pub fn update_command_with_install_root(
        &self,
        plane_id: &PlaneId,
        cli_exe: &Path,
        _install_root: Option<&Path>,
    ) -> Result<(PathBuf, Vec<String>), String> {
        if let Some(ov) = self.overrides.get(plane_id) {
            if let Some(ref prog) = ov.update_program {
                let args = ov
                    .update_args
                    .clone()
                    .unwrap_or_else(|| vec!["update".to_owned()]);
                return Ok((prog.clone(), args));
            }
            if let Some(ref args) = ov.update_args {
                return Ok((cli_exe.to_path_buf(), args.clone()));
            }
        }
        // Location-aware npm `--prefix` in-place update for Claude, Codex, and Gemini.
        if let Some(pkg) = crate::plane_installer::npm_package_for_plane(plane_id) {
            if let Some(prefix) = crate::plane_installer::detect_npm_prefix_root(cli_exe, pkg) {
                let is_local_prefix = cli_exe
                    .to_string_lossy()
                    .replace('\\', "/")
                    .to_ascii_lowercase()
                    .contains("/node_modules/.bin/");
                if is_local_prefix {
                    if let Some(npm) = self.resolve_npm() {
                        return Ok((
                            npm,
                            vec![
                                "install".to_owned(),
                                "--prefix".to_owned(),
                                prefix.to_string_lossy().into_owned(),
                                "--no-audit".to_owned(),
                                "--no-fund".to_owned(),
                                format!("{pkg}@latest"),
                            ],
                        ));
                    }
                    return Err(format!(
                        "npm install --prefix {} {pkg}@latest",
                        prefix.display()
                    ));
                }
            }
        }
        match plane_id.as_str() {
            skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID
            | skarn_protocol::CODEX_APP_SERVER_PLANE_ID
            | skarn_protocol::CLAUDE_AGENT_PLANE_ID => {
                Ok((cli_exe.to_path_buf(), vec!["update".to_owned()]))
            }
            skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
                if !self.is_gemini_npm_updatable(cli_exe) {
                    return Err(GEMINI_MANUAL_UPDATE_CMD.to_owned());
                }
                let Some(npm) = self.resolve_npm() else {
                    return Err(GEMINI_MANUAL_UPDATE_CMD.to_owned());
                };
                Ok((
                    npm,
                    vec![
                        "install".to_owned(),
                        "-g".to_owned(),
                        "@google/gemini-cli@latest".to_owned(),
                    ],
                ))
            }
            _ => Err("Unsupported external plane".to_owned()),
        }
    }
}

/// Detect whether a resolved `gemini` executable belongs to a global npm prefix/shim.
///
/// Cross-platform: checks both the literal path and canonical symlink target so
/// Linux/macOS symlinks into `lib/node_modules/@google/gemini-cli/` and Windows
/// `%APPDATA%\npm\gemini.cmd` shims are both recognized accurately while
/// Homebrew / Nix / standalone binaries return `false`.
pub fn is_npm_managed_gemini_binary(gemini_path: &Path) -> bool {
    let mut candidates = vec![gemini_path.to_path_buf()];
    if let Ok(canonical) = std::fs::canonicalize(gemini_path) {
        if canonical != gemini_path {
            candidates.push(canonical);
        }
    }
    for candidate in &candidates {
        let normalized = candidate
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        if normalized.contains("/node_modules/@google/gemini-cli/") {
            return true;
        }
        if crate::plane_installer::detect_npm_prefix_root(
            candidate,
            crate::plane_installer::GEMINI_NPM_PACKAGE,
        )
        .is_some()
        {
            return true;
        }
    }
    false
}
