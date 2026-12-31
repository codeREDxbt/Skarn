//! Non-blocking startup version check and explicit one-click CLI updater for
//! installed external coding planes (`Antigravity`, `Codex`, `Claude Agent`,
//! `Gemini CLI`).
//!
//! Security, ToS, and idle-draw invariants:
//! - Completely independent from Skarn's own app updater (`UPDATES_ENABLED = false`
//!   remains untouched).
//! - Version checks are strictly read-only, unauthenticated HTTPS GET metadata
//!   lookups (5s timeout, <= 64 KiB body, zero auth headers/cookies) plus bounded
//!   local `<cli> --version` probes (3s timeout).
//! - Never runs `claude update` during version checking.
//! - Never downloads or executes arbitrary binaries inside Skarn. Updates run
//!   ONLY on explicit user click (`UpdatePlaneCli`), delegating strictly to the
//!   vendor's unmodified CLI command (`agy update`, `codex update`,
//!   `claude update`, or verified npm global update for `gemini`).
//! - Zero periodic background timers at rest. Offline/timeout/rate-limit check
//!   failures fail quietly without spamming toasts.
//! - Rejects updating a plane while any session has an active streaming turn on
//!   that plane (`session_busy`), and cleanly closes all idle persistent
//!   subprocesses (`codex app-server`, `agy acp`, `gemini --acp`) before
//!   executing the update so Windows releases executable file locks.
//! - Enforces a hard wall-clock timeout (default 90s) and `ManagedChild`
//!   process-tree teardown on every update command (mitigating `claude update`
//!   hang bug #55828).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use skarn_protocol::{
    FrontendEvent, PlaneAuthState, PlaneId, PlaneLoginFlowState, PlaneModelOptionDto,
    PlaneUpdateInfoDto, PlaneUpdateState, ProtocolErrorDto,
};

use crate::cli_process::{
    agy_fallback_paths, find_executable, resolve_override_executable, run_bounded_cli_probe,
    sanitize_diagnostic_text, user_local_cli_fallback_paths,
};
use crate::sessions::SessionEngine;
use crate::state::EventLog;

/// Wall-clock timeout for local `<cli> --version` probes.
pub const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Wall-clock timeout for read-only remote release metadata lookups.
pub const METADATA_TIMEOUT: Duration = Duration::from_secs(5);

/// Hard wall-clock timeout for explicit vendor CLI update commands.
pub const UPDATE_COMMAND_TIMEOUT: Duration = Duration::from_secs(90);

/// Maximum stdout bytes captured from local `<cli> --version` probes (16 KiB).
pub const MAX_PROBE_STDOUT_BYTES: usize = 16 * 1024;

/// Maximum response body bytes read from remote metadata endpoints (64 KiB).
pub const MAX_METADATA_BYTES: usize = 64 * 1024;

/// Maximum stdout bytes captured from explicit vendor update commands (64 KiB).
pub const MAX_UPDATE_OUTPUT_BYTES: usize = 64 * 1024;

/// Official public metadata endpoints (read-only, zero auth).
pub const ANTIGRAVITY_RELEASES_URL: &str =
    "https://api.github.com/repos/google-antigravity/antigravity-cli/releases/latest";
pub const CODEX_NPM_LATEST_URL: &str = "https://registry.npmjs.org/@openai/codex/latest";
pub const CLAUDE_LATEST_URL: &str = "https://downloads.claude.ai/claude-code-releases/latest";
pub const GEMINI_NPM_LATEST_URL: &str = "https://registry.npmjs.org/@google/gemini-cli/latest";

/// Canonical manual update commands surfaced when self-update is unsupported.
pub const GEMINI_MANUAL_UPDATE_CMD: &str = "npm install -g @google/gemini-cli@latest";
pub const CODEX_MANUAL_UPDATE_CMD: &str = "npm install -g @openai/codex@latest";

fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Ordered list of external execution planes managed by [`PlaneUpdater`].
pub fn managed_plane_ids() -> [PlaneId; 4] {
    [
        PlaneId::antigravity_acp(),
        PlaneId::claude_agent_cli(),
        PlaneId::codex_app_server(),
        PlaneId::gemini_cli_acp(),
    ]
}

fn plane_display_name(plane_id: &PlaneId) -> &'static str {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => "Antigravity",
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => "Claude Agent",
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => "Codex",
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => "Gemini CLI",
        _ => "External plane",
    }
}

fn is_managed_plane(plane_id: &PlaneId) -> bool {
    matches!(
        plane_id.as_str(),
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID
            | skarn_protocol::CLAUDE_AGENT_PLANE_ID
            | skarn_protocol::CODEX_APP_SERVER_PLANE_ID
            | skarn_protocol::GEMINI_CLI_ACP_PLANE_ID
    )
}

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

/// Injectable runtime configuration for [`PlaneUpdater`].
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
    fn metadata_url(&self, plane_id: &PlaneId) -> Option<String> {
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

    fn resolve_executable(&self, plane_id: &PlaneId) -> Option<PathBuf> {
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

    fn resolve_npm(&self) -> Option<PathBuf> {
        if let Some(ref path) = self.npm_override {
            return path.is_file().then(|| path.clone());
        }
        if self.only_overridden_planes {
            return None;
        }
        find_executable(&["npm"], &[])
    }

    fn version_args(&self, plane_id: &PlaneId) -> Vec<String> {
        if let Some(args) = self
            .overrides
            .get(plane_id)
            .and_then(|o| o.version_args.as_ref())
        {
            return args.clone();
        }
        vec!["--version".to_owned()]
    }

    fn extra_env(&self, plane_id: &PlaneId) -> Vec<(String, String)> {
        self.overrides
            .get(plane_id)
            .map(|o| o.extra_env.clone())
            .unwrap_or_default()
    }

    fn is_gemini_npm_updatable(&self, gemini_exe: &Path) -> bool {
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

#[derive(Clone, Debug, Eq, PartialEq)]
struct Semver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<String>,
}

impl Semver {
    fn display_normalized(&self) -> String {
        match self.prerelease.as_deref() {
            Some(pre) => format!("{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

impl Ord for Semver {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => {
                compare_prerelease(self.prerelease.as_deref(), other.prerelease.as_deref())
            }
            ord => ord,
        }
    }
}

impl PartialOrd for Semver {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(left), Some(right)) => {
            let mut li = left.split('.');
            let mut ri = right.split('.');
            loop {
                match (li.next(), ri.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(la), Some(rb)) => {
                        if la == rb {
                            continue;
                        }
                        let la_num = la
                            .bytes()
                            .all(|b| b.is_ascii_digit())
                            .then(|| la.parse::<u64>().ok())
                            .flatten();
                        let rb_num = rb
                            .bytes()
                            .all(|b| b.is_ascii_digit())
                            .then(|| rb.parse::<u64>().ok())
                            .flatten();
                        return match (la_num, rb_num) {
                            (Some(ln), Some(rn)) => ln.cmp(&rn),
                            // SemVer 2.0.0 §11.4.4.3: numeric identifiers have lower precedence than non-numeric.
                            (Some(_), None) => Ordering::Less,
                            (None, Some(_)) => Ordering::Greater,
                            (None, None) => la.cmp(rb),
                        };
                    }
                }
            }
        }
    }
}

fn parse_semver_token(raw_token: &str) -> Option<Semver> {
    let trimmed = raw_token
        .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '"' | '\''));
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    // Strip SemVer build metadata (`+...`) before validating core/prerelease.
    let without_build = without_v
        .split_once('+')
        .map_or(without_v, |(head, _)| head);
    let (core, prerelease) = match without_build.split_once('-') {
        Some((head, pre)) => {
            if pre.is_empty()
                || pre.split('.').any(|part| {
                    part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return None;
            }
            (head, Some(pre.to_owned()))
        }
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    // Reject 4-part strings like `1.2.3.4` or IP addresses like `127.0.0.1`.
    if parts.next().is_some() {
        return None;
    }
    if major_s.is_empty()
        || minor_s.is_empty()
        || patch_s.is_empty()
        || !major_s.bytes().all(|b| b.is_ascii_digit())
        || !minor_s.bytes().all(|b| b.is_ascii_digit())
        || !patch_s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let major = major_s.parse::<u64>().ok()?;
    let minor = minor_s.parse::<u64>().ok()?;
    let patch = patch_s.parse::<u64>().ok()?;
    Some(Semver {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn parse_semver(raw: &str) -> Option<Semver> {
    raw.split_whitespace().find_map(parse_semver_token)
}

/// Extract a `(major, minor, patch)` triple from CLI version output such as
/// `"2.1.358 (Claude Code)"`, `"codex-cli 0.172.0"`, `"v1.6.4"`, or `"0.74.0"`.
pub fn parse_semver_triple(raw: &str) -> Option<(u64, u64, u64)> {
    let parsed = parse_semver(raw)?;
    Some((parsed.major, parsed.minor, parsed.patch))
}

/// Extract a normalized semver display string (without leading `v`), preserving
/// any valid SemVer pre-release suffix.
pub fn extract_semver_string(raw: &str) -> Option<String> {
    parse_semver(raw).map(|s| s.display_normalized())
}

/// Return `true` strictly when both inputs contain valid semver versions and
/// `latest` has higher SemVer 2.0.0 precedence than `installed`.
pub fn is_newer_version(installed: &str, latest: &str) -> bool {
    match (parse_semver(installed), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Parse GitHub Releases API `releases/latest` JSON (`tag_name`).
pub fn parse_github_release_version(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    let tag = val.get("tag_name")?.as_str()?.trim();
    extract_semver_string(tag)
}

/// Parse npm registry `latest` JSON (`version`).
pub fn parse_npm_registry_version(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    let version = val.get("version")?.as_str()?.trim();
    extract_semver_string(version)
}

/// Parse a trimmed single-line plain-text semver payload (Claude `latest` endpoint).
/// Rejects multi-line HTML/error responses cleanly.
pub fn parse_plain_text_version(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.lines().count() != 1 {
        return None;
    }
    extract_semver_string(trimmed)
}

fn parse_metadata_response(plane_id: &PlaneId, body: &str) -> Option<String> {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => parse_github_release_version(body),
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID | skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
            parse_npm_registry_version(body)
        }
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => parse_plain_text_version(body),
        _ => None,
    }
}

fn sanitize_branding(text: &str) -> String {
    text.replace("Claude Code", "Claude Agent")
        .replace("claude code", "Claude Agent")
}

fn concise_error_line(display_name: &str, exit_code: Option<i32>, output: &str) -> String {
    let clean = sanitize_branding(&sanitize_diagnostic_text(output));
    let first_line = clean
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let summary = if !first_line.is_empty() {
        let mut s = first_line.to_owned();
        if s.chars().count() > 140 {
            s = s.chars().take(139).collect();
            s.push('…');
        }
        s
    } else if let Some(code) = exit_code {
        format!("{display_name} update failed (exit {code}).")
    } else {
        format!("{display_name} update failed.")
    };
    summary
}

fn looks_like_codex_self_update_unsupported(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    [
        "not supported",
        "unsupported",
        "managed by",
        "homebrew",
        "brew upgrade",
        "npm install",
        "reinstall",
        "manual",
        "unknown command",
        "unrecognized subcommand",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

struct UpdateClaimGuard {
    engine: Arc<SessionEngine>,
    plane_id: PlaneId,
}

impl Drop for UpdateClaimGuard {
    fn drop(&mut self) {
        self.engine.planes().finish_plane_update(&self.plane_id);
    }
}

/// Map an [`crate::plane_discovery::AgyAcpProbeResult`] into `(auth_state, account_label, models, refresh_status)`.
/// Never falls back to `agy login --status`; surfaces sanitized ACP diagnostics honestly.
pub(crate) fn resolve_agy_acp_probe_result(
    result: crate::plane_discovery::AgyAcpProbeResult,
    prev_account: Option<String>,
    prev_models: Vec<PlaneModelOptionDto>,
) -> (
    PlaneAuthState,
    Option<String>,
    Vec<PlaneModelOptionDto>,
    Option<String>,
) {
    match result {
        crate::plane_discovery::AgyAcpProbeResult::Authenticated {
            account_label: acp_label,
            models: acp_models,
            slash_commands: _,
        } => {
            let account_label = acp_label.or(prev_account);
            if acp_models.is_empty() {
                (
                    PlaneAuthState::Authenticated,
                    account_label,
                    prev_models,
                    Some("No models returned".to_owned()),
                )
            } else {
                let status = if acp_models.len() == 1 {
                    "Loaded 1 model".to_owned()
                } else {
                    format!("Loaded {} models", acp_models.len())
                };
                (
                    PlaneAuthState::Authenticated,
                    account_label,
                    acp_models,
                    Some(status),
                )
            }
        }
        crate::plane_discovery::AgyAcpProbeResult::AuthRequired { reason } => {
            let status = match reason {
                Some(msg) if !msg.is_empty() => format!(
                    "Sign-in required ({})",
                    crate::plane_discovery::truncate_utf8_chars(&msg, 64)
                ),
                _ => "Sign-in required".to_owned(),
            };
            (PlaneAuthState::AuthRequired, None, Vec::new(), Some(status))
        }
        crate::plane_discovery::AgyAcpProbeResult::TimedOut(timeout) => (
            PlaneAuthState::Unknown,
            prev_account,
            prev_models,
            Some(format!("ACP probe timed out after {}s", timeout.as_secs())),
        ),
        crate::plane_discovery::AgyAcpProbeResult::ProtocolUnavailable { reason } => {
            let status = match reason {
                Some(msg) if !msg.is_empty() => format!("ACP probe failed: {msg}"),
                _ => "ACP probe failed: binary did not speak ACP".to_owned(),
            };
            (
                PlaneAuthState::Unknown,
                prev_account,
                prev_models,
                Some(status),
            )
        }
    }
}

/// Enforce the single-source-of-truth invariant: `AuthRequired` and `NotInstalled`
/// never retain stale `account_label`, `models`, or `slash_commands`.
fn normalize_auth_fields(
    auth_state: PlaneAuthState,
    account_label: Option<String>,
    models: Vec<PlaneModelOptionDto>,
) -> (Option<String>, Vec<PlaneModelOptionDto>) {
    if matches!(
        auth_state,
        PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
    ) {
        (None, Vec::new())
    } else {
        (account_label, models)
    }
}

/// Overlay fresher discovery state onto a cached `PlaneUpdateInfoDto` entry
/// without clobbering active `Updating` entries, in-flight refresh banners,
/// or previously cached non-empty `slash_commands`.
fn sync_discovery_into_entry(
    entry: &mut PlaneUpdateInfoDto,
    disc: &crate::plane_discovery::CachedDiscovery,
) {
    if entry.state == PlaneUpdateState::Updating {
        return;
    }
    let should_apply =
        disc.auth_state != PlaneAuthState::Unknown || entry.auth_state == PlaneAuthState::Unknown;
    if should_apply {
        let (account_label, models) = normalize_auth_fields(
            disc.auth_state,
            disc.account_label.clone(),
            disc.models.clone(),
        );
        entry.auth_state = disc.auth_state;
        entry.account_label = account_label;
        entry.available_models = models;
        if matches!(
            disc.auth_state,
            PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
        ) {
            entry.slash_commands.clear();
        } else if !disc.slash_commands.is_empty() {
            entry.slash_commands = disc.slash_commands.clone();
        }
    } else if !disc.slash_commands.is_empty() {
        entry.slash_commands = disc.slash_commands.clone();
    }
    if !entry.models_refreshing && disc.last_refresh_status.is_some() {
        entry.last_refresh_status = disc.last_refresh_status.clone();
    }
}

/// Manages non-blocking version checks and explicit one-click updates for
/// installed external coding plane CLIs.
///
/// Lock ordering invariant: always acquire `updates` before `login_flows`,
/// and `login_flows` before `discovery`.
pub struct PlaneUpdater {
    config: Mutex<PlaneUpdaterConfig>,
    updates: Mutex<BTreeMap<PlaneId, PlaneUpdateInfoDto>>,
    login_flows: Mutex<BTreeMap<PlaneId, PlaneLoginFlowState>>,
    discovery: Arc<crate::plane_discovery::PlaneDiscoveryCache>,
    app_data_dir: Mutex<Option<PathBuf>>,
    workspace_root: Mutex<Option<PathBuf>>,
    event_log: Mutex<Option<std::sync::Weak<EventLog>>>,
    refreshing_planes: Arc<Mutex<std::collections::BTreeSet<PlaneId>>>,
    check_in_flight: Arc<AtomicBool>,
}

impl Default for PlaneUpdater {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaneUpdater {
    pub fn new() -> Self {
        Self {
            config: Mutex::new(PlaneUpdaterConfig::default()),
            updates: Mutex::new(BTreeMap::new()),
            login_flows: Mutex::new(BTreeMap::new()),
            discovery: Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new()),
            app_data_dir: Mutex::new(None),
            workspace_root: Mutex::new(None),
            event_log: Mutex::new(None),
            refreshing_planes: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            check_in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Bind an `EventLog` so live `PlaneDiscoveryCache` slash-command updates
    /// emitted by active ACP sessions broadcast `PlaneUpdatesChanged` immediately.
    pub fn bind_event_log(self: &Arc<Self>, log: Arc<EventLog>) {
        *self.event_log.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::downgrade(&log));
        let weak_updater = Arc::downgrade(self);
        self.discovery
            .set_change_listener(Arc::new(move |_plane_id| {
                if let Some(updater) = weak_updater.upgrade() {
                    let maybe_log = updater
                        .event_log
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                        .and_then(std::sync::Weak::upgrade);
                    if let Some(log) = maybe_log {
                        updater.emit_snapshot(&log);
                    }
                }
            }));
    }

    /// Track the active workspace root so isolated ACP probes include
    /// repo-local `.agents/skills/*` slash commands when present.
    pub fn set_workspace_root(&self, root: Option<PathBuf>) {
        *self
            .workspace_root
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = root;
    }

    /// Update the live login flow state for `plane_id` and broadcast `PlaneUpdatesChanged`.
    pub fn set_login_flow(&self, log: &EventLog, plane_id: &PlaneId, flow: PlaneLoginFlowState) {
        {
            let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
            let mut flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
            flows.insert(plane_id.clone(), flow.clone());
            let entry = map
                .entry(plane_id.clone())
                .or_insert_with(|| PlaneUpdateInfoDto {
                    plane_id: plane_id.clone(),
                    installed_version: None,
                    latest_version: None,
                    state: PlaneUpdateState::Unknown,
                    can_self_update: true,
                    manual_command: None,
                    message: None,
                    checked_at_epoch_secs: None,
                    auth_state: PlaneAuthState::Unknown,
                    available_models: Vec::new(),
                    slash_commands: Vec::new(),
                    account_label: None,
                    models_refreshing: false,
                    last_refresh_status: None,
                    login_flow: None,
                });
            entry.login_flow = Some(flow);
        }
        self.emit_snapshot(log);
    }

    /// Apply a fresh isolated `probe_antigravity_acp` outcome into discovery cache + DTO map
    /// (optionally transitioning `login_flow` atomically) and broadcast `PlaneUpdatesChanged`.
    pub fn apply_antigravity_probe_result(
        &self,
        log: &EventLog,
        plane_id: &PlaneId,
        result: crate::plane_discovery::AgyAcpProbeResult,
        next_login_flow: Option<PlaneLoginFlowState>,
    ) {
        let prev_disc = self.discovery.get(plane_id);
        let prev_models = prev_disc
            .as_ref()
            .map(|d| d.models.clone())
            .unwrap_or_default();
        let prev_slash_commands = prev_disc
            .as_ref()
            .map(|d| d.slash_commands.clone())
            .unwrap_or_default();
        let prev_account = prev_disc.and_then(|d| d.account_label);
        let incoming_slash_commands = match &result {
            crate::plane_discovery::AgyAcpProbeResult::Authenticated { slash_commands, .. } => {
                if slash_commands.is_empty() {
                    prev_slash_commands
                } else {
                    slash_commands.clone()
                }
            }
            crate::plane_discovery::AgyAcpProbeResult::AuthRequired { .. } => Vec::new(),
            _ => prev_slash_commands,
        };
        let (auth_state, account_label, models, refresh_status) =
            resolve_agy_acp_probe_result(result, prev_account, prev_models);
        let (account_label, models) = normalize_auth_fields(auth_state, account_label, models);
        let slash_commands = if matches!(
            auth_state,
            PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
        ) {
            Vec::new()
        } else {
            incoming_slash_commands
        };
        self.discovery.replace_with_slash_commands(
            plane_id,
            auth_state,
            account_label.clone(),
            models.clone(),
            slash_commands.clone(),
            refresh_status.clone(),
        );
        {
            let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
            let mut flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
            let login_flow = match next_login_flow {
                Some(flow) => {
                    flows.insert(plane_id.clone(), flow.clone());
                    Some(flow)
                }
                None => flows.get(plane_id).cloned(),
            };
            let entry = map
                .entry(plane_id.clone())
                .or_insert_with(|| PlaneUpdateInfoDto {
                    plane_id: plane_id.clone(),
                    installed_version: None,
                    latest_version: None,
                    state: PlaneUpdateState::Unknown,
                    can_self_update: true,
                    manual_command: None,
                    message: None,
                    checked_at_epoch_secs: None,
                    auth_state: PlaneAuthState::Unknown,
                    available_models: Vec::new(),
                    slash_commands: Vec::new(),
                    account_label: None,
                    models_refreshing: false,
                    last_refresh_status: None,
                    login_flow: None,
                });
            entry.auth_state = auth_state;
            entry.account_label = account_label;
            entry.available_models = models;
            entry.slash_commands = slash_commands;
            entry.models_refreshing = false;
            entry.last_refresh_status = refresh_status;
            entry.login_flow = login_flow;
        }
        self.emit_snapshot(log);
    }

    /// Configure Skarn's platform app-data directory so every `agy` subprocess
    /// receives Skarn's isolated Antigravity profile environment.
    pub fn set_app_data_dir(&self, dir: PathBuf) {
        *self.app_data_dir.lock().unwrap_or_else(|p| p.into_inner()) = Some(dir);
    }

    /// Clear cached discovery and update state for `plane_id` (e.g. after uninstall).
    pub fn clear_plane_state(&self, plane_id: &PlaneId) {
        self.discovery.remove(plane_id);
        self.refreshing_planes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(plane_id);
        let mut updates = self.updates.lock().unwrap_or_else(|p| p.into_inner());
        let mut flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
        updates.remove(plane_id);
        flows.remove(plane_id);
    }

    fn effective_extra_env(
        cfg: &PlaneUpdaterConfig,
        app_data_dir: Option<&Path>,
        plane_id: &PlaneId,
    ) -> Vec<(String, String)> {
        let overrides = cfg.extra_env(plane_id);
        if plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
            if let Some(root) = app_data_dir {
                let profile = crate::plane_discovery::antigravity_profile_paths(root);
                let _ = crate::plane_discovery::ensure_antigravity_profile_dirs(&profile);
                return crate::plane_discovery::merge_env_overrides(
                    crate::plane_discovery::antigravity_isolated_env(&profile),
                    &overrides,
                );
            }
        }
        overrides
    }

    /// Access the shared auth-state and live-model discovery cache.
    pub fn discovery_cache(&self) -> Arc<crate::plane_discovery::PlaneDiscoveryCache> {
        Arc::clone(&self.discovery)
    }

    /// Resolve the active auth state and live model list for `plane_id` from cache.
    pub fn cached_discovery(
        &self,
        plane_id: &PlaneId,
    ) -> Option<crate::plane_discovery::CachedDiscovery> {
        self.discovery.get(plane_id)
    }

    /// Resolve the active executable path for `plane_id` honoring user overrides,
    /// `PATH`, and user-local fallback directories.
    pub fn resolve_executable(&self, plane_id: &PlaneId) -> Option<PathBuf> {
        let cfg = self.config.lock().unwrap_or_else(|p| p.into_inner());
        cfg.resolve_executable(plane_id)
    }

    /// Replace updater config (intended for offline E2E tests).
    pub fn set_config(&self, config: PlaneUpdaterConfig) {
        *self.config.lock().unwrap_or_else(|p| p.into_inner()) = config;
    }

    /// Update persisted per-plane binary path overrides used for version and update checks.
    pub fn set_user_binary_overrides(&self, overrides: &skarn_settings::PlaneBinaryOverrides) {
        let mut cfg = self.config.lock().unwrap_or_else(|p| p.into_inner());
        cfg.user_overrides.clear();
        for (plane_id, raw) in [
            (PlaneId::antigravity_acp(), overrides.antigravity.as_deref()),
            (
                PlaneId::claude_agent_cli(),
                overrides.claude_agent.as_deref(),
            ),
            (PlaneId::codex_app_server(), overrides.codex.as_deref()),
            (PlaneId::gemini_cli_acp(), overrides.gemini_cli.as_deref()),
        ] {
            if let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) {
                cfg.user_overrides.insert(plane_id, trimmed.to_owned());
            }
        }
    }

    /// Re-discover installed external CLI planes and probe `<cli> --version`,
    /// local auth status (`agy login --status`, `claude auth status`, `codex login status`,
    /// Gemini local credential presence), and live models (`agy models`) off the UI thread.
    /// Zero outbound LLM inference requests (safe in `local_only` mode).
    pub fn probe_local_plane_versions(self: &Arc<Self>, log: Arc<EventLog>) {
        self.probe_planes_internal(log, None, true);
    }

    /// Re-query live auth status and models for a single plane (or all installed planes
    /// when `plane_id` is `None`) off the UI thread without stalling render.
    pub fn refresh_plane_models(self: &Arc<Self>, log: Arc<EventLog>, plane_id: Option<PlaneId>) {
        self.probe_planes_internal(log, plane_id, false);
    }

    fn probe_planes_internal(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        target_plane: Option<PlaneId>,
        probe_versions: bool,
    ) {
        // Deduplicate concurrent explicit refreshes for the same plane.
        let mut claimed_refresh = Vec::new();
        if let Some(ref pid) = target_plane {
            let mut active = self
                .refreshing_planes
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if !active.insert(pid.clone()) {
                return;
            }
            claimed_refresh.push(pid.clone());
        } else {
            let mut active = self
                .refreshing_planes
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            for pid in managed_plane_ids() {
                if active.insert(pid.clone()) {
                    claimed_refresh.push(pid);
                }
            }
            if claimed_refresh.is_empty() {
                return;
            }
        }

        // Immediately emit `models_refreshing = true` so Settings & Composer show
        // an active spinner and disable duplicate clicks while the probe runs.
        if !probe_versions {
            let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
            let flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
            for pid in &claimed_refresh {
                let flow = flows.get(pid).cloned();
                let entry = map
                    .entry(pid.clone())
                    .or_insert_with(|| PlaneUpdateInfoDto {
                        plane_id: pid.clone(),
                        installed_version: None,
                        latest_version: None,
                        state: PlaneUpdateState::Unknown,
                        can_self_update: true,
                        manual_command: None,
                        message: None,
                        checked_at_epoch_secs: None,
                        auth_state: PlaneAuthState::Unknown,
                        available_models: Vec::new(),
                        slash_commands: Vec::new(),
                        account_label: None,
                        models_refreshing: false,
                        last_refresh_status: None,
                        login_flow: flow,
                    });
                entry.models_refreshing = true;
                entry.last_refresh_status = Some("Refreshing…".to_owned());
            }
            drop(flows);
            drop(map);
            self.emit_snapshot(&log);
        }

        let updater = Arc::clone(self);
        let config = self
            .config
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let app_data_dir = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let workspace_root = self
            .workspace_root
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let refreshing_set = Arc::clone(&self.refreshing_planes);

        crate::async_rt::spawn(async move {
            struct RefreshClaimGuard {
                set: Arc<Mutex<std::collections::BTreeSet<PlaneId>>>,
                pids: Vec<PlaneId>,
            }
            impl Drop for RefreshClaimGuard {
                fn drop(&mut self) {
                    let mut guard = self.set.lock().unwrap_or_else(|p| p.into_inner());
                    for pid in &self.pids {
                        guard.remove(pid);
                    }
                }
            }
            let _refresh_guard = RefreshClaimGuard {
                set: refreshing_set,
                pids: claimed_refresh.clone(),
            };

            let discovery_cfg = config.clone();
            let filter_pid = target_plane.clone();
            let allowed_set: std::collections::BTreeSet<PlaneId> =
                claimed_refresh.iter().cloned().collect();
            let discovered: Vec<(PlaneId, PathBuf)> = tokio::task::spawn_blocking(move || {
                managed_plane_ids()
                    .into_iter()
                    .filter(|pid| {
                        filter_pid.as_ref().is_none_or(|t| t == pid) && allowed_set.contains(pid)
                    })
                    .filter_map(|pid| discovery_cfg.resolve_executable(&pid).map(|p| (pid, p)))
                    .collect()
            })
            .await
            .unwrap_or_default();

            let installed_set: std::collections::BTreeSet<PlaneId> =
                discovered.iter().map(|(pid, _)| pid.clone()).collect();

            if target_plane.is_none() {
                let mut keep_set = installed_set.clone();
                let updates_guard = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                for (pid, info) in updates_guard.iter() {
                    if info.state == PlaneUpdateState::Updating {
                        keep_set.insert(pid.clone());
                    }
                }
                drop(updates_guard);
                updater.discovery.clear_missing(&keep_set);
            }

            let mut set = tokio::task::JoinSet::new();
            for (pid, exe) in discovered {
                let cfg = config.clone();
                let app_data_for_task = app_data_dir.clone();
                let ws_root_for_task = workspace_root.clone();
                let prev_disc = updater.discovery.get(&pid);
                let prev_models = prev_disc
                    .as_ref()
                    .map(|d| d.models.clone())
                    .unwrap_or_default();
                let prev_slash_commands = prev_disc
                    .as_ref()
                    .map(|d| d.slash_commands.clone())
                    .unwrap_or_default();
                let prev_account = prev_disc.and_then(|d| d.account_label);
                set.spawn(async move {
                    let can_self_update = match pid.as_str() {
                        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
                            cfg.is_gemini_npm_updatable(&exe)
                        }
                        _ => true,
                    };
                    let version_args = cfg.version_args(&pid);
                    let extra_env =
                        Self::effective_extra_env(&cfg, app_data_for_task.as_deref(), &pid);
                    let env_refs: Vec<(&str, &str)> = extra_env
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    let cwd = std::env::temp_dir();
                    let installed = if probe_versions {
                        probe_installed_version(
                            &exe,
                            &version_args,
                            &cwd,
                            &env_refs,
                            cfg.probe_timeout,
                        )
                        .await
                    } else {
                        None
                    };
                    let mut agy_acp_handled = false;
                    let mut auth_state = PlaneAuthState::Unknown;
                    let mut account_label: Option<String> = None;
                    let mut models: Vec<PlaneModelOptionDto> = Vec::new();
                    let mut slash_commands: Vec<skarn_protocol::PlaneSlashCommand> =
                        prev_slash_commands.clone();
                    let mut refresh_status: Option<String> = None;

                    // Antigravity stores isolated `agy acp --login` tokens under
                    // `<root>/app-data`, which `agy login --status` and `agy models` do not read.
                    // Probe the unmodified `agy acp` server directly over stdio and never fall
                    // back to `agy login --status` when an isolated profile is active.
                    if pid.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                        if let Some(root) = app_data_for_task.as_deref() {
                            let profile = crate::plane_discovery::antigravity_profile_paths(root);
                            let _ =
                                crate::plane_discovery::ensure_antigravity_profile_dirs(&profile);
                            let profile_args =
                                crate::plane_discovery::antigravity_acp_profile_args(&profile);
                            let acp_timeout = cfg
                                .acp_probe_timeout
                                .unwrap_or(crate::plane_discovery::MODEL_DISCOVERY_TIMEOUT);
                            let res = crate::plane_discovery::probe_antigravity_acp_in_cwd(
                                &exe,
                                &profile_args,
                                &env_refs,
                                ws_root_for_task.as_deref(),
                                acp_timeout,
                            )
                            .await;
                            slash_commands = match &res {
                                crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                                    slash_commands: fresh,
                                    ..
                                } => {
                                    if fresh.is_empty() {
                                        prev_slash_commands.clone()
                                    } else {
                                        fresh.clone()
                                    }
                                }
                                crate::plane_discovery::AgyAcpProbeResult::AuthRequired {
                                    ..
                                } => Vec::new(),
                                _ => prev_slash_commands.clone(),
                            };
                            let (next_auth, next_account, next_models, next_status) =
                                resolve_agy_acp_probe_result(
                                    res,
                                    prev_account.clone(),
                                    prev_models.clone(),
                                );
                            agy_acp_handled = true;
                            auth_state = next_auth;
                            account_label = next_account;
                            models = next_models;
                            refresh_status = next_status;
                        }
                    }

                    if !agy_acp_handled {
                        let auth = crate::plane_discovery::probe_plane_auth_state_with_label(
                            &pid,
                            &exe,
                            &env_refs,
                            crate::plane_discovery::AUTH_PROBE_TIMEOUT,
                        )
                        .await;
                        auth_state = auth.state;
                        account_label = if auth_state == PlaneAuthState::Authenticated {
                            auth.account_label.or(prev_account)
                        } else if auth_state == PlaneAuthState::AuthRequired {
                            None
                        } else {
                            prev_account
                        };
                        let (next_models, next_status) = if auth_state
                            == PlaneAuthState::Authenticated
                        {
                            match crate::plane_discovery::probe_plane_models_detailed(
                                &pid,
                                &exe,
                                &env_refs,
                                crate::plane_discovery::MODEL_DISCOVERY_TIMEOUT,
                            )
                            .await
                            {
                                crate::plane_discovery::ModelProbeOutcome::Loaded(live) => {
                                    let status = if live.len() == 1 {
                                        "Loaded 1 model".to_owned()
                                    } else {
                                        format!("Loaded {} models", live.len())
                                    };
                                    (live, Some(status))
                                }
                                crate::plane_discovery::ModelProbeOutcome::TimedOut(timeout) => (
                                    prev_models,
                                    Some(format!(
                                        "Model refresh timed out after {}s",
                                        timeout.as_secs()
                                    )),
                                ),
                                crate::plane_discovery::ModelProbeOutcome::Failed(msg) => {
                                    (prev_models, Some(msg))
                                }
                                crate::plane_discovery::ModelProbeOutcome::Unsupported => {
                                    let resolved = if !prev_models.is_empty() {
                                        prev_models
                                    } else {
                                        crate::plane_discovery::evergreen_plane_model_aliases(&pid)
                                    };
                                    let status = if resolved.is_empty() {
                                        "Connected".to_owned()
                                    } else if resolved.len() == 1 {
                                        "Loaded 1 model".to_owned()
                                    } else {
                                        format!("Loaded {} models", resolved.len())
                                    };
                                    (resolved, Some(status))
                                }
                            }
                        } else if auth_state == PlaneAuthState::AuthRequired {
                            (
                                Vec::new(),
                                Some("Sign-in required — finish sign-in in Terminal".to_owned()),
                            )
                        } else {
                            (prev_models, Some("Auth check timed out".to_owned()))
                        };
                        models = next_models;
                        refresh_status = next_status;
                    }
                    (
                        pid,
                        installed,
                        can_self_update,
                        auth_state,
                        account_label,
                        models,
                        slash_commands,
                        refresh_status,
                    )
                });
            }

            let mut probed = Vec::new();
            while let Some(joined) = set.join_next().await {
                if let Ok(item) = joined {
                    probed.push(item);
                }
            }

            {
                let mut map = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = updater
                    .login_flows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                // Clear `models_refreshing` and stale discovery/auth state for any claimed plane that was uninstalled.
                for pid in &claimed_refresh {
                    if !installed_set.contains(pid) {
                        let is_updating = map
                            .get(pid)
                            .is_some_and(|e| e.state == PlaneUpdateState::Updating);
                        if !is_updating {
                            updater.discovery.remove(pid);
                        }
                        if let Some(entry) = map.get_mut(pid) {
                            entry.models_refreshing = false;
                            entry.last_refresh_status = Some("Not installed".to_owned());
                            if !is_updating {
                                entry.auth_state = PlaneAuthState::NotInstalled;
                                entry.account_label = None;
                                entry.available_models.clear();
                                entry.slash_commands.clear();
                                entry.installed_version = None;
                            }
                        }
                    }
                }
                if target_plane.is_none() {
                    let mut keep_set = installed_set.clone();
                    for (pid, info) in map.iter() {
                        if info.state == PlaneUpdateState::Updating {
                            keep_set.insert(pid.clone());
                        }
                    }
                    updater.discovery.clear_missing(&keep_set);
                    map.retain(|pid, _| keep_set.contains(pid));
                }
                for (
                    pid,
                    installed,
                    can_self_update,
                    auth_state,
                    account_label,
                    models,
                    slash_commands,
                    refresh_status,
                ) in probed
                {
                    let prev = map.get(&pid).cloned();
                    if prev
                        .as_ref()
                        .is_some_and(|p| p.state == PlaneUpdateState::Updating)
                    {
                        continue;
                    }
                    let (account_label, models) =
                        normalize_auth_fields(auth_state, account_label, models);
                    let slash_commands = if matches!(
                        auth_state,
                        PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
                    ) {
                        Vec::new()
                    } else if slash_commands.is_empty() {
                        prev.as_ref()
                            .map(|p| p.slash_commands.clone())
                            .unwrap_or_default()
                    } else {
                        slash_commands
                    };
                    updater.discovery.replace_with_slash_commands(
                        &pid,
                        auth_state,
                        account_label.clone(),
                        models.clone(),
                        slash_commands.clone(),
                        refresh_status.clone(),
                    );
                    let installed = installed
                        .or_else(|| prev.as_ref().and_then(|p| p.installed_version.clone()));
                    let latest = prev.as_ref().and_then(|p| p.latest_version.clone());
                    let checked_at = prev.as_ref().and_then(|p| p.checked_at_epoch_secs);
                    let (state, manual_command, message) =
                        match (installed.as_deref(), latest.as_deref()) {
                            (Some(cur), Some(lat)) if is_newer_version(cur, lat) => {
                                if !can_self_update
                                    && pid.as_str() == skarn_protocol::GEMINI_CLI_ACP_PLANE_ID
                                {
                                    (
                                        PlaneUpdateState::ManualRequired,
                                        Some(GEMINI_MANUAL_UPDATE_CMD.to_owned()),
                                        Some("Update via npm or your package manager".to_owned()),
                                    )
                                } else {
                                    (PlaneUpdateState::UpdateAvailable, None, None)
                                }
                            }
                            (Some(_), Some(_)) => (PlaneUpdateState::UpToDate, None, None),
                            _ => (PlaneUpdateState::Unknown, None, None),
                        };
                    let login_flow = flows.get(&pid).cloned();
                    map.insert(
                        pid.clone(),
                        PlaneUpdateInfoDto {
                            plane_id: pid,
                            installed_version: installed,
                            latest_version: latest,
                            state,
                            can_self_update,
                            manual_command,
                            message,
                            checked_at_epoch_secs: checked_at,
                            auth_state,
                            available_models: models,
                            slash_commands,
                            account_label,
                            models_refreshing: false,
                            last_refresh_status: refresh_status,
                            login_flow,
                        },
                    );
                }
            }
            updater.emit_snapshot(&log);
        });
    }

    /// Return the current cached update map reconciled with `PlaneDiscoveryCache`
    /// without touching the network or disk.
    pub fn snapshot(&self) -> BTreeMap<PlaneId, PlaneUpdateInfoDto> {
        let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
        for (pid, entry) in map.iter_mut() {
            if let Some(disc) = self.discovery.get(pid) {
                sync_discovery_into_entry(entry, &disc);
            }
        }
        map.clone()
    }

    /// Return the current cached update entry for `plane_id`, reconciled with `PlaneDiscoveryCache`.
    pub fn update_for(&self, plane_id: &PlaneId) -> Option<PlaneUpdateInfoDto> {
        let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.get_mut(plane_id)?;
        if let Some(disc) = self.discovery.get(plane_id) {
            sync_discovery_into_entry(entry, &disc);
        }
        Some(entry.clone())
    }

    fn emit_snapshot(&self, log: &EventLog) {
        let updates = self.snapshot();
        log.record(FrontendEvent::PlaneUpdatesChanged { updates }, None);
    }

    /// Trigger a single non-blocking version check across all installed external
    /// coding planes. Safe to call on startup: never spawns periodic timers,
    /// skips uninstalled planes, skips checks under `local_only`, and fails
    /// quietly without toast spam on offline/timeout/rate-limit errors.
    pub fn check_all_updates(self: &Arc<Self>, log: Arc<EventLog>, local_only: bool) {
        if local_only {
            return;
        }
        if self
            .check_in_flight
            .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
            .is_err()
        {
            return;
        }
        let updater = Arc::clone(self);
        let config = self
            .config
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let check_flag = Arc::clone(&self.check_in_flight);

        crate::async_rt::spawn(async move {
            struct CheckFlagGuard(Arc<AtomicBool>);
            impl Drop for CheckFlagGuard {
                fn drop(&mut self) {
                    self.0.store(false, AtomicOrdering::Release);
                }
            }
            let _flag_guard = CheckFlagGuard(check_flag);

            // Discover installed binaries on a blocking thread so startup never stalls.
            let discovery_cfg = config.clone();
            let discovered: Vec<(PlaneId, PathBuf)> = tokio::task::spawn_blocking(move || {
                managed_plane_ids()
                    .into_iter()
                    .filter_map(|pid| discovery_cfg.resolve_executable(&pid).map(|p| (pid, p)))
                    .collect()
            })
            .await
            .unwrap_or_default();

            let installed_set: std::collections::BTreeSet<PlaneId> =
                discovered.iter().map(|(pid, _)| pid.clone()).collect();

            // Mark installed (non-updating) planes as `Checking`; prune uninstalled non-updating entries.
            let mut changed = false;
            {
                let mut map = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = updater
                    .login_flows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                let prev_len = map.len();
                let mut keep_set = installed_set.clone();
                for (pid, info) in map.iter() {
                    if info.state == PlaneUpdateState::Updating {
                        keep_set.insert(pid.clone());
                    }
                }
                updater.discovery.clear_missing(&keep_set);
                map.retain(|pid, _| keep_set.contains(pid));
                if map.len() != prev_len {
                    changed = true;
                }
                for (pid, exe) in &discovered {
                    if let Some(existing) = map.get(pid) {
                        if existing.state == PlaneUpdateState::Updating {
                            continue;
                        }
                    }
                    let can_self_update = match pid.as_str() {
                        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
                            config.is_gemini_npm_updatable(exe)
                        }
                        _ => true,
                    };
                    let prev_installed = map.get(pid).and_then(|e| e.installed_version.clone());
                    let prev_latest = map.get(pid).and_then(|e| e.latest_version.clone());
                    let prev_checked = map.get(pid).and_then(|e| e.checked_at_epoch_secs);
                    let prev_auth = map
                        .get(pid)
                        .map(|e| e.auth_state)
                        .unwrap_or(PlaneAuthState::Unknown);
                    let prev_models = map
                        .get(pid)
                        .map(|e| e.available_models.clone())
                        .unwrap_or_default();
                    let prev_slash_commands = map
                        .get(pid)
                        .map(|e| e.slash_commands.clone())
                        .unwrap_or_default();
                    let prev_account = map.get(pid).and_then(|e| e.account_label.clone());
                    let prev_refreshing = map.get(pid).is_some_and(|e| e.models_refreshing);
                    let prev_refresh_status =
                        map.get(pid).and_then(|e| e.last_refresh_status.clone());
                    let login_flow = flows.get(pid).cloned();
                    map.insert(
                        pid.clone(),
                        PlaneUpdateInfoDto {
                            plane_id: pid.clone(),
                            installed_version: prev_installed,
                            latest_version: prev_latest,
                            state: PlaneUpdateState::Checking,
                            can_self_update,
                            manual_command: None,
                            message: None,
                            checked_at_epoch_secs: prev_checked,
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: prev_refreshing,
                            last_refresh_status: prev_refresh_status,
                            login_flow,
                        },
                    );
                    changed = true;
                }
            }
            if changed {
                updater.emit_snapshot(&log);
            }
            if discovered.is_empty() {
                return;
            }

            let app_data_dir = updater
                .app_data_dir
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            let mut set = tokio::task::JoinSet::new();
            for (pid, exe) in discovered {
                let cfg = config.clone();
                let prev_disc = updater.discovery.get(&pid);
                let app_data_for_task = app_data_dir.clone();
                set.spawn(async move {
                    check_single_plane(&cfg, pid, exe, prev_disc, app_data_for_task.as_deref())
                        .await
                });
            }

            let mut results = Vec::new();
            while let Some(joined) = set.join_next().await {
                if let Ok(info) = joined {
                    results.push(info);
                }
            }

            {
                let mut map = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = updater
                    .login_flows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                for mut info in results {
                    if let Some(current) = map.get(&info.plane_id) {
                        if current.state == PlaneUpdateState::Updating {
                            continue;
                        }
                        if current.models_refreshing {
                            info.models_refreshing = true;
                            info.last_refresh_status = current.last_refresh_status.clone();
                        } else if current.last_refresh_status.is_some() {
                            info.last_refresh_status = current.last_refresh_status.clone();
                        }
                        if current.auth_state != PlaneAuthState::Unknown
                            || info.auth_state == PlaneAuthState::Unknown
                        {
                            let (account_label, models) = normalize_auth_fields(
                                current.auth_state,
                                current.account_label.clone(),
                                current.available_models.clone(),
                            );
                            info.auth_state = current.auth_state;
                            info.account_label = account_label;
                            info.available_models = models;
                            if matches!(
                                current.auth_state,
                                PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
                            ) {
                                info.slash_commands.clear();
                            } else if !current.slash_commands.is_empty() {
                                info.slash_commands = current.slash_commands.clone();
                            }
                        }
                    }
                    if let Some(disc) = updater.discovery.get(&info.plane_id) {
                        sync_discovery_into_entry(&mut info, &disc);
                    }
                    info.login_flow = flows.get(&info.plane_id).cloned();
                    map.insert(info.plane_id.clone(), info);
                }
            }
            updater.emit_snapshot(&log);
        });
    }

    /// Execute an explicit, user-initiated CLI update for `plane_id`.
    ///
    /// - Rejects active streaming turns on `plane_id` with `session_busy`.
    /// - Deduplicates concurrent updates for the same `plane_id`.
    /// - Closes idle persistent subprocesses for `plane_id` BEFORE invoking
    ///   the vendor update command so Windows does not fail on locked binaries.
    /// - Enforces a hard wall-clock timeout and full process-tree teardown.
    pub fn start_plane_update(
        self: &Arc<Self>,
        engine: &Arc<SessionEngine>,
        log: Arc<EventLog>,
        plane_id: &PlaneId,
    ) -> Result<(), ProtocolErrorDto> {
        self.start_plane_update_with_policy(engine, log, plane_id, false, None)
    }

    /// Execute an explicit, user-initiated CLI update for `plane_id`, honoring
    /// `local_only` mode and updating custom `install_root` / `--prefix` installs in place.
    pub fn start_plane_update_with_policy(
        self: &Arc<Self>,
        engine: &Arc<SessionEngine>,
        log: Arc<EventLog>,
        plane_id: &PlaneId,
        local_only: bool,
        install_root: Option<PathBuf>,
    ) -> Result<(), ProtocolErrorDto> {
        if local_only {
            return Err(ProtocolErrorDto::new(
                "local_only_mode",
                "CLI updates are disabled in Local-only privacy mode.",
                false,
            ));
        }
        if !is_managed_plane(plane_id) {
            return Err(ProtocolErrorDto::new(
                "unsupported_plane_update",
                "In-app CLI updates are only supported for external coding planes.",
                false,
            ));
        }

        // Atomic busy / duplicate-update claim.
        let claimed = engine.try_claim_plane_update(plane_id)?;
        if !claimed {
            // Another update is already in flight for this plane — deduplicate cleanly.
            return Ok(());
        }
        let guard = UpdateClaimGuard {
            engine: Arc::clone(engine),
            plane_id: plane_id.clone(),
        };

        let config = self
            .config
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let display_name = plane_display_name(plane_id);
        let Some(cli_exe) = config.resolve_executable(plane_id) else {
            drop(guard);
            return Err(ProtocolErrorDto::new(
                "execution_plane_unavailable",
                format!("{display_name} is not installed on PATH."),
                false,
            ));
        };

        let (update_program, update_args) = match config.update_command_with_install_root(
            plane_id,
            &cli_exe,
            install_root.as_deref(),
        ) {
            Ok(pair) => pair,
            Err(manual_cmd) => {
                drop(guard);
                let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
                let prev = map.get(plane_id).cloned();
                let login_flow = flows.get(plane_id).cloned();
                map.insert(
                    plane_id.clone(),
                    PlaneUpdateInfoDto {
                        plane_id: plane_id.clone(),
                        installed_version: prev.as_ref().and_then(|p| p.installed_version.clone()),
                        latest_version: prev.as_ref().and_then(|p| p.latest_version.clone()),
                        state: PlaneUpdateState::ManualRequired,
                        can_self_update: false,
                        manual_command: Some(manual_cmd),
                        message: Some("Update via npm or your package manager".to_owned()),
                        checked_at_epoch_secs: Some(now_epoch_secs()),
                        auth_state: prev
                            .as_ref()
                            .map(|p| p.auth_state)
                            .unwrap_or(PlaneAuthState::Unknown),
                        available_models: prev
                            .as_ref()
                            .map(|p| p.available_models.clone())
                            .unwrap_or_default(),
                        slash_commands: prev
                            .as_ref()
                            .map(|p| p.slash_commands.clone())
                            .unwrap_or_default(),
                        account_label: prev.as_ref().and_then(|p| p.account_label.clone()),
                        models_refreshing: prev.as_ref().is_some_and(|p| p.models_refreshing),
                        last_refresh_status: prev
                            .as_ref()
                            .and_then(|p| p.last_refresh_status.clone()),
                        login_flow,
                    },
                );
                drop(flows);
                drop(map);
                self.emit_snapshot(&log);
                return Ok(());
            }
        };

        // Mark `Updating` before returning so the UI reflects progress immediately.
        let prev_info = {
            let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
            let flows = self.login_flows.lock().unwrap_or_else(|p| p.into_inner());
            let prev = map.get(plane_id).cloned();
            let login_flow = flows.get(plane_id).cloned();
            map.insert(
                plane_id.clone(),
                PlaneUpdateInfoDto {
                    plane_id: plane_id.clone(),
                    installed_version: prev.as_ref().and_then(|p| p.installed_version.clone()),
                    latest_version: prev.as_ref().and_then(|p| p.latest_version.clone()),
                    state: PlaneUpdateState::Updating,
                    can_self_update: true,
                    manual_command: None,
                    message: Some(format!("Updating {display_name}…")),
                    checked_at_epoch_secs: prev.as_ref().and_then(|p| p.checked_at_epoch_secs),
                    auth_state: prev
                        .as_ref()
                        .map(|p| p.auth_state)
                        .unwrap_or(PlaneAuthState::Unknown),
                    available_models: prev
                        .as_ref()
                        .map(|p| p.available_models.clone())
                        .unwrap_or_default(),
                    slash_commands: prev
                        .as_ref()
                        .map(|p| p.slash_commands.clone())
                        .unwrap_or_default(),
                    account_label: prev.as_ref().and_then(|p| p.account_label.clone()),
                    models_refreshing: prev.as_ref().is_some_and(|p| p.models_refreshing),
                    last_refresh_status: prev.as_ref().and_then(|p| p.last_refresh_status.clone()),
                    login_flow,
                },
            );
            prev
        };
        self.emit_snapshot(&log);

        let updater = Arc::clone(self);
        let target_plane_id = plane_id.clone();
        let engine_for_task = Arc::clone(engine);
        let app_data_dir = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let extra_env =
            Self::effective_extra_env(&config, app_data_dir.as_deref(), &target_plane_id);
        let version_args = config.version_args(&target_plane_id);
        let probe_timeout = config.probe_timeout;
        let update_timeout = config.update_timeout;

        crate::async_rt::spawn(async move {
            let _claim_guard = guard;

            // Close all idle persistent subprocesses for this plane BEFORE updating
            // so Windows releases locked executables (`codex app-server`, `agy acp`, `gemini --acp`).
            engine_for_task
                .planes()
                .close_all_sessions_for(&target_plane_id)
                .await;

            let env_refs: Vec<(&str, &str)> = extra_env
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let cwd = std::env::temp_dir();

            let prev_auth = prev_info
                .as_ref()
                .map(|p| p.auth_state)
                .unwrap_or(PlaneAuthState::Unknown);
            let prev_models = prev_info
                .as_ref()
                .map(|p| p.available_models.clone())
                .unwrap_or_default();
            let prev_slash_commands = prev_info
                .as_ref()
                .map(|p| p.slash_commands.clone())
                .unwrap_or_default();
            let prev_account = prev_info.as_ref().and_then(|p| p.account_label.clone());
            let prev_refresh_status = prev_info
                .as_ref()
                .and_then(|p| p.last_refresh_status.clone());
            let mut next_info = match run_bounded_cli_probe(
                &update_program,
                &update_args,
                &cwd,
                &env_refs,
                update_timeout,
                MAX_UPDATE_OUTPUT_BYTES,
            )
            .await
            {
                Ok(output) if output.timed_out => PlaneUpdateInfoDto {
                    plane_id: target_plane_id.clone(),
                    installed_version: prev_info.as_ref().and_then(|p| p.installed_version.clone()),
                    latest_version: prev_info.as_ref().and_then(|p| p.latest_version.clone()),
                    state: PlaneUpdateState::Failed,
                    can_self_update: true,
                    manual_command: None,
                    message: Some(format!(
                        "{display_name} update timed out after {}s and was terminated.",
                        update_timeout.as_secs()
                    )),
                    checked_at_epoch_secs: Some(now_epoch_secs()),
                    auth_state: prev_auth,
                    available_models: prev_models,
                    slash_commands: prev_slash_commands,
                    account_label: prev_account,
                    models_refreshing: false,
                    last_refresh_status: prev_refresh_status,
                    login_flow: None,
                },
                Ok(output) if output.success => {
                    // Re-probe `<cli> --version` to verify the updated installation truthfully.
                    let reprobed = probe_installed_version(
                        &cli_exe,
                        &version_args,
                        &cwd,
                        &env_refs,
                        probe_timeout,
                    )
                    .await;
                    let latest = prev_info.as_ref().and_then(|p| p.latest_version.clone());
                    let prev_ver = prev_info.as_ref().and_then(|p| p.installed_version.clone());
                    match reprobed {
                        Some(new_ver) => {
                            let still_older = latest
                                .as_deref()
                                .is_some_and(|lat| is_newer_version(&new_ver, lat));
                            if still_older {
                                PlaneUpdateInfoDto {
                                    plane_id: target_plane_id.clone(),
                                    installed_version: Some(new_ver.clone()),
                                    latest_version: latest,
                                    state: PlaneUpdateState::UpdateAvailable,
                                    can_self_update: true,
                                    manual_command: None,
                                    message: Some(format!(
                                        "{display_name} update finished, still on {new_ver}."
                                    )),
                                    checked_at_epoch_secs: Some(now_epoch_secs()),
                                    auth_state: prev_auth,
                                    available_models: prev_models,
                                    slash_commands: prev_slash_commands,
                                    account_label: prev_account,
                                    models_refreshing: false,
                                    last_refresh_status: prev_refresh_status,
                                    login_flow: None,
                                }
                            } else {
                                PlaneUpdateInfoDto {
                                    plane_id: target_plane_id.clone(),
                                    installed_version: Some(new_ver.clone()),
                                    latest_version: latest.or_else(|| Some(new_ver.clone())),
                                    state: PlaneUpdateState::UpToDate,
                                    can_self_update: true,
                                    manual_command: None,
                                    message: Some(format!("Updated {display_name} to {new_ver}")),
                                    checked_at_epoch_secs: Some(now_epoch_secs()),
                                    auth_state: prev_auth,
                                    available_models: prev_models,
                                    slash_commands: prev_slash_commands,
                                    account_label: prev_account,
                                    models_refreshing: false,
                                    last_refresh_status: prev_refresh_status,
                                    login_flow: None,
                                }
                            }
                        }
                        None => PlaneUpdateInfoDto {
                            plane_id: target_plane_id.clone(),
                            installed_version: prev_ver,
                            latest_version: latest,
                            state: PlaneUpdateState::Updated,
                            can_self_update: true,
                            manual_command: None,
                            message: Some(format!("{display_name} update completed.")),
                            checked_at_epoch_secs: Some(now_epoch_secs()),
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: false,
                            last_refresh_status: prev_refresh_status,
                            login_flow: None,
                        },
                    }
                }
                Ok(output) => {
                    let combined = if output.stderr.trim().is_empty() {
                        output.stdout.as_str()
                    } else {
                        output.stderr.as_str()
                    };
                    let combined_all = format!("{}\n{}", output.stdout, output.stderr);
                    if target_plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID
                        && combined_all
                            .to_ascii_lowercase()
                            .contains("update already in progress")
                    {
                        PlaneUpdateInfoDto {
                            plane_id: target_plane_id.clone(),
                            installed_version: prev_info
                                .as_ref()
                                .and_then(|p| p.installed_version.clone()),
                            latest_version: prev_info
                                .as_ref()
                                .and_then(|p| p.latest_version.clone()),
                            state: PlaneUpdateState::UpdateAvailable,
                            can_self_update: true,
                            manual_command: None,
                            message: Some(
                                "An Antigravity update is already in progress. Check again shortly."
                                    .to_owned(),
                            ),
                            checked_at_epoch_secs: Some(now_epoch_secs()),
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: false,
                            last_refresh_status: prev_refresh_status,
                            login_flow: None,
                        }
                    } else if target_plane_id.as_str() == skarn_protocol::CODEX_APP_SERVER_PLANE_ID
                        && looks_like_codex_self_update_unsupported(&combined_all)
                    {
                        PlaneUpdateInfoDto {
                            plane_id: target_plane_id.clone(),
                            installed_version: prev_info
                                .as_ref()
                                .and_then(|p| p.installed_version.clone()),
                            latest_version: prev_info
                                .as_ref()
                                .and_then(|p| p.latest_version.clone()),
                            state: PlaneUpdateState::ManualRequired,
                            can_self_update: false,
                            manual_command: Some(CODEX_MANUAL_UPDATE_CMD.to_owned()),
                            message: Some(
                                "Install method does not support `codex update`.".to_owned(),
                            ),
                            checked_at_epoch_secs: Some(now_epoch_secs()),
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: false,
                            last_refresh_status: prev_refresh_status,
                            login_flow: None,
                        }
                    } else {
                        PlaneUpdateInfoDto {
                            plane_id: target_plane_id.clone(),
                            installed_version: prev_info
                                .as_ref()
                                .and_then(|p| p.installed_version.clone()),
                            latest_version: prev_info
                                .as_ref()
                                .and_then(|p| p.latest_version.clone()),
                            state: PlaneUpdateState::Failed,
                            can_self_update: true,
                            manual_command: None,
                            message: Some(concise_error_line(
                                display_name,
                                output.exit_code,
                                combined,
                            )),
                            checked_at_epoch_secs: Some(now_epoch_secs()),
                            auth_state: prev_auth,
                            available_models: prev_models,
                            slash_commands: prev_slash_commands,
                            account_label: prev_account,
                            models_refreshing: false,
                            last_refresh_status: prev_refresh_status,
                            login_flow: None,
                        }
                    }
                }
                Err(err) => PlaneUpdateInfoDto {
                    plane_id: target_plane_id.clone(),
                    installed_version: prev_info.as_ref().and_then(|p| p.installed_version.clone()),
                    latest_version: prev_info.as_ref().and_then(|p| p.latest_version.clone()),
                    state: PlaneUpdateState::Failed,
                    can_self_update: true,
                    manual_command: None,
                    message: Some(sanitize_branding(&sanitize_diagnostic_text(&format!(
                        "{display_name} update failed to start: {err}"
                    )))),
                    checked_at_epoch_secs: Some(now_epoch_secs()),
                    auth_state: prev_auth,
                    available_models: prev_models,
                    slash_commands: prev_slash_commands,
                    account_label: prev_account,
                    models_refreshing: false,
                    last_refresh_status: prev_refresh_status,
                    login_flow: None,
                },
            };

            {
                let mut map = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                let flows = updater
                    .login_flows
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if let Some(disc) = updater.discovery.get(&target_plane_id) {
                    let prev_state = next_info.state;
                    next_info.state = PlaneUpdateState::Unknown;
                    sync_discovery_into_entry(&mut next_info, &disc);
                    next_info.state = prev_state;
                }
                next_info.login_flow = flows.get(&target_plane_id).cloned();
                map.insert(target_plane_id, next_info);
            }
            updater.emit_snapshot(&log);
        });

        Ok(())
    }
}

async fn probe_installed_version(
    program: &Path,
    args: &[String],
    cwd: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Option<String> {
    let output = run_bounded_cli_probe(
        program,
        args,
        cwd,
        extra_env,
        timeout,
        MAX_PROBE_STDOUT_BYTES,
    )
    .await
    .ok()?;
    if output.timed_out || !output.success {
        return None;
    }
    extract_semver_string(&output.stdout).or_else(|| extract_semver_string(&output.stderr))
}

async fn check_single_plane(
    config: &PlaneUpdaterConfig,
    plane_id: PlaneId,
    exe: PathBuf,
    prev_discovery: Option<crate::plane_discovery::CachedDiscovery>,
    app_data_dir: Option<&Path>,
) -> PlaneUpdateInfoDto {
    let checked_at = now_epoch_secs();
    let can_self_update = match plane_id.as_str() {
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => config.is_gemini_npm_updatable(&exe),
        _ => true,
    };
    let version_args = config.version_args(&plane_id);
    let extra_env = PlaneUpdater::effective_extra_env(config, app_data_dir, &plane_id);
    let env_refs: Vec<(&str, &str)> = extra_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let cwd = std::env::temp_dir();

    // Never run `claude update` during checking — strictly `--version`.
    let installed_version =
        probe_installed_version(&exe, &version_args, &cwd, &env_refs, config.probe_timeout).await;

    let auth_state = prev_discovery
        .as_ref()
        .map(|d| d.auth_state)
        .unwrap_or(PlaneAuthState::Unknown);
    let account_label = prev_discovery
        .as_ref()
        .and_then(|d| d.account_label.clone());
    let last_refresh_status = prev_discovery
        .as_ref()
        .and_then(|d| d.last_refresh_status.clone());
    let slash_commands = prev_discovery
        .as_ref()
        .map(|d| d.slash_commands.clone())
        .unwrap_or_default();
    let available_models: Vec<PlaneModelOptionDto> =
        prev_discovery.map(|d| d.models).unwrap_or_default();

    let Some(installed) = installed_version.clone() else {
        return PlaneUpdateInfoDto {
            plane_id,
            installed_version: None,
            latest_version: None,
            state: PlaneUpdateState::Unknown,
            can_self_update,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(checked_at),
            auth_state,
            available_models,
            slash_commands,
            account_label,
            models_refreshing: false,
            last_refresh_status,
            login_flow: None,
        };
    };

    let Some(url) = config.metadata_url(&plane_id) else {
        return PlaneUpdateInfoDto {
            plane_id,
            installed_version: Some(installed),
            latest_version: None,
            state: PlaneUpdateState::Unknown,
            can_self_update,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(checked_at),
            auth_state,
            available_models,
            slash_commands,
            account_label,
            models_refreshing: false,
            last_refresh_status,
            login_flow: None,
        };
    };

    let body = match skarn_ai::fetch_bounded_metadata_text(
        &url,
        config.metadata_timeout,
        MAX_METADATA_BYTES,
        config.allow_loopback_http,
    )
    .await
    {
        Ok(text) => text,
        Err(_) => {
            // Fail quietly when offline, rate-limited, or timed out (no toast spam).
            return PlaneUpdateInfoDto {
                plane_id,
                installed_version: Some(installed),
                latest_version: None,
                state: PlaneUpdateState::Unknown,
                can_self_update,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(checked_at),
                auth_state,
                available_models,
                slash_commands,
                account_label,
                models_refreshing: false,
                last_refresh_status,
                login_flow: None,
            };
        }
    };

    let Some(latest) = parse_metadata_response(&plane_id, &body) else {
        return PlaneUpdateInfoDto {
            plane_id,
            installed_version: Some(installed),
            latest_version: None,
            state: PlaneUpdateState::Unknown,
            can_self_update,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(checked_at),
            auth_state,
            available_models,
            slash_commands,
            account_label,
            models_refreshing: false,
            last_refresh_status,
            login_flow: None,
        };
    };

    if is_newer_version(&installed, &latest) {
        if !can_self_update && plane_id.as_str() == skarn_protocol::GEMINI_CLI_ACP_PLANE_ID {
            PlaneUpdateInfoDto {
                plane_id,
                installed_version: Some(installed),
                latest_version: Some(latest),
                state: PlaneUpdateState::ManualRequired,
                can_self_update: false,
                manual_command: Some(GEMINI_MANUAL_UPDATE_CMD.to_owned()),
                message: Some("Update via npm or your package manager".to_owned()),
                checked_at_epoch_secs: Some(checked_at),
                auth_state,
                available_models,
                slash_commands,
                account_label,
                models_refreshing: false,
                last_refresh_status,
                login_flow: None,
            }
        } else {
            PlaneUpdateInfoDto {
                plane_id,
                installed_version: Some(installed),
                latest_version: Some(latest),
                state: PlaneUpdateState::UpdateAvailable,
                can_self_update,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(checked_at),
                auth_state,
                available_models,
                slash_commands,
                account_label,
                models_refreshing: false,
                last_refresh_status,
                login_flow: None,
            }
        }
    } else {
        PlaneUpdateInfoDto {
            plane_id,
            installed_version: Some(installed),
            latest_version: Some(latest),
            state: PlaneUpdateState::UpToDate,
            can_self_update,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(checked_at),
            auth_state,
            available_models,
            slash_commands,
            account_label,
            models_refreshing: false,
            last_refresh_status,
            login_flow: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_extraction_handles_all_four_cli_formats_and_malformed_text() {
        assert_eq!(
            parse_semver_triple("2.1.358 (Claude Code)"),
            Some((2, 1, 358))
        );
        assert_eq!(
            extract_semver_string("2.1.358 (Claude Code)"),
            Some("2.1.358".into())
        );
        assert_eq!(parse_semver_triple("codex-cli 0.172.0"), Some((0, 172, 0)));
        assert_eq!(
            extract_semver_string("codex-cli 0.172.0"),
            Some("0.172.0".into())
        );
        assert_eq!(parse_semver_triple("v1.6.4"), Some((1, 6, 4)));
        assert_eq!(extract_semver_string("v1.6.4"), Some("1.6.4".into()));
        assert_eq!(parse_semver_triple("0.74.0"), Some((0, 74, 0)));
        assert_eq!(
            extract_semver_string("v2.0.0-rc.1+build.42"),
            Some("2.0.0-rc.1".into())
        );
        assert_eq!(parse_semver_triple("unknown version"), None);
        assert_eq!(parse_semver_triple("1.2"), None);
        assert_eq!(parse_semver_triple("1.2.3.4"), None);
        assert_eq!(parse_semver_triple("127.0.0.1"), None);
        assert_eq!(parse_semver_triple(""), None);
    }

    #[test]
    fn semver_comparison_handles_prereleases_and_upgrades() {
        assert!(is_newer_version("1.6.3", "1.6.4"));
        assert!(is_newer_version("0.74.0", "0.75.0"));
        assert!(is_newer_version("2.1.358 (Claude Code)", "2.2.0"));
        assert!(is_newer_version("codex-cli 0.172.0", "0.173.1"));
        assert!(!is_newer_version("1.6.4", "1.6.4"));
        assert!(!is_newer_version("1.6.5", "1.6.4"));
        assert!(is_newer_version("1.6.4-beta.1", "1.6.4"));
        assert!(!is_newer_version("1.6.4", "1.6.4-beta.1"));
        assert!(is_newer_version("1.6.4-alpha.1", "1.6.4-alpha.2"));
        assert!(is_newer_version("1.6.4-alpha.1", "1.6.4-beta.1"));
        assert!(is_newer_version("1.6.4-1", "1.6.4-alpha"));
        assert!(!is_newer_version("not-a-version", "1.6.4"));
        assert!(!is_newer_version("1.6.4", "nightly"));
    }

    #[test]
    fn response_parsers_handle_github_npm_and_claude_plain_text() {
        assert_eq!(
            parse_github_release_version(r#"{"tag_name":"v1.6.4","html_url":"https://x"}"#),
            Some("1.6.4".into())
        );
        assert_eq!(parse_github_release_version(r#"{"name":"oops"}"#), None);
        assert_eq!(
            parse_npm_registry_version(r#"{"name":"@openai/codex","version":"0.173.0"}"#),
            Some("0.173.0".into())
        );
        assert_eq!(parse_npm_registry_version(r#"{"error":"not found"}"#), None);
        assert_eq!(
            parse_plain_text_version("2.1.359\n"),
            Some("2.1.359".into())
        );
        assert_eq!(
            parse_plain_text_version("  v2.1.359  "),
            Some("2.1.359".into())
        );
        assert_eq!(
            parse_plain_text_version("<!doctype html>\n<html>2.1.359</html>"),
            None
        );
        assert_eq!(parse_plain_text_version("bad"), None);
    }

    #[test]
    fn gemini_npm_prefix_detection_accepts_npm_layouts_and_rejects_standalone() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp
            .path()
            .join("node_modules")
            .join("@google")
            .join("gemini-cli")
            .join("package.json");
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&pkg, r#"{"name":"@google/gemini-cli"}"#).unwrap();
        let shim = tmp.path().join("gemini.cmd");
        std::fs::write(&shim, "@echo off\r\n").unwrap();
        assert!(is_npm_managed_gemini_binary(&shim));

        let unix_tmp = tempfile::tempdir().unwrap();
        let unix_pkg = unix_tmp
            .path()
            .join("lib")
            .join("node_modules")
            .join("@google")
            .join("gemini-cli")
            .join("package.json");
        std::fs::create_dir_all(unix_pkg.parent().unwrap()).unwrap();
        std::fs::write(&unix_pkg, r#"{"name":"@google/gemini-cli"}"#).unwrap();
        let unix_bin = unix_tmp.path().join("bin").join("gemini");
        std::fs::create_dir_all(unix_bin.parent().unwrap()).unwrap();
        std::fs::write(&unix_bin, "#!/bin/sh\n").unwrap();
        assert!(is_npm_managed_gemini_binary(&unix_bin));

        let standalone = tempfile::tempdir().unwrap();
        let bin = standalone.path().join("gemini");
        std::fs::write(&bin, "binary").unwrap();
        assert!(!is_npm_managed_gemini_binary(&bin));
    }

    #[test]
    fn busy_plane_is_rejected_and_concurrent_update_is_deduplicated() {
        let registry = crate::plane::PlaneRegistry::with_native_skarn();
        let plane_id = PlaneId::codex_app_server();
        let req_id = skarn_protocol::RequestId::new("req-busy").unwrap();

        registry.record_active_request(req_id.clone(), plane_id.clone());
        let err = registry
            .try_claim_plane_update(&plane_id)
            .expect_err("active request must block update");
        assert_eq!(err.code, "session_busy");

        registry.clear_active_request(&req_id);
        assert!(registry.try_claim_plane_update(&plane_id).unwrap());
        assert!(
            !registry.try_claim_plane_update(&plane_id).unwrap(),
            "second concurrent claim must deduplicate cleanly"
        );
        let busy_during_update = registry
            .try_record_active_request(
                skarn_protocol::RequestId::new("req-during-upd").unwrap(),
                plane_id.clone(),
            )
            .expect_err("turn starting during update must be rejected");
        assert_eq!(busy_during_update.code, "plane_updating");

        registry.finish_plane_update(&plane_id);
        assert!(registry
            .try_record_active_request(
                skarn_protocol::RequestId::new("req-after-upd").unwrap(),
                plane_id,
            )
            .is_ok());
    }

    #[test]
    fn branding_sanitizer_preserves_claude_agent_name() {
        let msg = concise_error_line("Claude Agent", Some(1), "Claude Code update error: failed");
        assert!(!msg.contains("Claude Code"));
        assert!(msg.contains("Claude Agent"));
    }

    #[test]
    fn location_aware_update_targets_custom_npm_prefix_in_place() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake_npm = tmp.path().join("npm");
        std::fs::write(&fake_npm, "#!/bin/sh\n").unwrap();

        let cfg = PlaneUpdaterConfig {
            npm_override: Some(fake_npm.clone()),
            only_overridden_planes: true,
            ..Default::default()
        };

        for (plane_id, pkg, bin) in [
            (
                PlaneId::codex_app_server(),
                crate::plane_installer::CODEX_NPM_PACKAGE,
                "codex",
            ),
            (
                PlaneId::gemini_cli_acp(),
                crate::plane_installer::GEMINI_NPM_PACKAGE,
                "gemini",
            ),
            (
                PlaneId::claude_agent_cli(),
                crate::plane_installer::CLAUDE_NPM_PACKAGE,
                "claude",
            ),
        ] {
            let prefix = tmp.path().join(bin);
            let pkg_json = prefix
                .join("node_modules")
                .join(pkg.split('/').next().unwrap())
                .join(pkg.split('/').nth(1).unwrap())
                .join("package.json");
            std::fs::create_dir_all(pkg_json.parent().unwrap()).unwrap();
            std::fs::write(&pkg_json, "{}").unwrap();
            let shim = prefix.join("node_modules").join(".bin").join(bin);
            std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
            std::fs::write(&shim, "#!/bin/sh\n").unwrap();

            let (prog, args) = cfg
                .update_command_with_install_root(&plane_id, &shim, Some(tmp.path()))
                .expect("in-place update command");
            assert_eq!(prog, fake_npm);
            assert_eq!(args[0], "install");
            assert_eq!(args[1], "--prefix");
            assert_eq!(args[2], prefix.to_string_lossy().as_ref());
            assert!(args.contains(&format!("{pkg}@latest")));
            assert!(!args.contains(&"-g".to_owned()));
        }
    }

    #[test]
    fn local_only_blocks_plane_update_immediately() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = crate::SkarnRuntime::from_settings_path(dir.path().join("settings.json"));
        let core_id = rt.bootstrap().core_instance_id;
        let make_env = |payload| skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: Some(core_id.clone()),
            request_id: skarn_protocol::RequestId::new("req-local-only").unwrap(),
            session_id: None,
            payload,
        };
        rt.dispatch_result(make_env(skarn_protocol::FrontendCommand::SettingsUpdate {
            patch: skarn_protocol::SettingsPatchDto {
                local_only: Some(true),
                ..Default::default()
            },
        }))
        .expect("enable local_only");

        let err = rt
            .dispatch_result(make_env(skarn_protocol::FrontendCommand::UpdatePlaneCli {
                plane_id: PlaneId::codex_app_server(),
            }))
            .expect_err("local_only must block update");
        assert_eq!(err.code, "local_only_mode");

        let install_err = rt
            .dispatch_result(make_env(skarn_protocol::FrontendCommand::InstallPlaneCli {
                plane_id: PlaneId::codex_app_server(),
                target_dir: Some(dir.path().to_string_lossy().into_owned()),
            }))
            .expect_err("local_only must block install");
        assert_eq!(install_err.code, "local_only_mode");

        let login_err = rt
            .dispatch_result(make_env(skarn_protocol::FrontendCommand::LoginPlaneCli {
                plane_id: PlaneId::codex_app_server(),
            }))
            .expect_err("local_only must block login");
        assert_eq!(login_err.code, "local_only_mode");

        let agy_login_err = rt
            .dispatch_result(make_env(skarn_protocol::FrontendCommand::LoginPlaneCli {
                plane_id: PlaneId::antigravity_acp(),
            }))
            .expect_err("local_only must block antigravity login");
        assert_eq!(agy_login_err.code, "local_only_mode");

        let submit_err = rt
            .dispatch_result(make_env(
                skarn_protocol::FrontendCommand::SubmitPlaneLoginCode {
                    plane_id: PlaneId::antigravity_acp(),
                    code: "dummy".to_owned(),
                },
            ))
            .expect_err("local_only must block submit code");
        assert_eq!(submit_err.code, "local_only_mode");
    }

    #[cfg(unix)]
    fn write_unix_exec(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write unix test binary");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod unix test binary");
        path
    }

    #[cfg(windows)]
    fn write_win_ps_shim(dir: &Path, name: &str, ps_body: &str) -> PathBuf {
        let ps_path = dir.join(format!("{name}.ps1"));
        let cmd_path = dir.join(format!("{name}.cmd"));
        std::fs::write(&ps_path, ps_body).expect("write ps1 script");
        let cmd_body = format!(
            "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
            ps_path.display()
        );
        std::fs::write(&cmd_path, cmd_body).expect("write cmd shim");
        cmd_path
    }

    fn wait_for_refresh_done(
        updater: &Arc<PlaneUpdater>,
        plane_id: &PlaneId,
        timeout: Duration,
    ) -> PlaneUpdateInfoDto {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(info) = updater.snapshot().get(plane_id).cloned() {
                if !info.models_refreshing
                    && info.last_refresh_status.as_deref() != Some("Refreshing…")
                {
                    return info;
                }
            }
            if std::time::Instant::now() >= deadline {
                panic!(
                    "timed out waiting for plane refresh; snapshot={:?}",
                    updater.snapshot().get(plane_id)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn isolated_antigravity_never_falls_back_to_login_status_on_protocol_error_or_timeout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let marker = tmp.path().join("invocations.log");
        let marker_str = marker.to_string_lossy().into_owned();

        #[cfg(unix)]
        let fake_err = write_unix_exec(
            tmp.path(),
            "fake-agy-proto-err",
            &format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\necho \"acp crash for alice@example.com Bearer secret_tok_54321\" >&2\nexit 1\n",
                marker_str.replace('\'', "'\\''")
            ),
        );
        #[cfg(windows)]
        let fake_err = write_win_ps_shim(
            tmp.path(),
            "fake-agy-proto-err",
            &format!(
                "Add-Content -LiteralPath '{}' -Value ($args -join ' ')\n[Console]::Error.WriteLine('acp crash for alice@example.com Bearer secret_tok_54321')\nexit 1\n",
                marker_str.replace('\'', "''")
            ),
        );

        let updater = Arc::new(PlaneUpdater::new());
        updater.set_app_data_dir(tmp.path().to_path_buf());
        let mut overrides = BTreeMap::new();
        overrides.insert(
            PlaneId::antigravity_acp(),
            PlaneCliOverride {
                executable: Some(fake_err),
                ..Default::default()
            },
        );
        updater.set_config(PlaneUpdaterConfig {
            overrides,
            only_overridden_planes: true,
            acp_probe_timeout: Some(Duration::from_secs(5)),
            ..Default::default()
        });
        let log = Arc::new(EventLog::new(
            skarn_protocol::CoreInstanceId::new("test-no-fallback").unwrap(),
        ));

        // Seed an active login_flow to verify refresh preserves it untouched.
        let active_flow = PlaneLoginFlowState::AwaitingCode {
            auth_url: "https://accounts.google.com/o/oauth2/auth?state=keep".to_owned(),
            message: "Paste code".to_owned(),
        };
        updater.set_login_flow(&log, &PlaneId::antigravity_acp(), active_flow.clone());

        updater.refresh_plane_models(Arc::clone(&log), Some(PlaneId::antigravity_acp()));
        let info = wait_for_refresh_done(
            &updater,
            &PlaneId::antigravity_acp(),
            Duration::from_secs(8),
        );
        assert_eq!(info.auth_state, PlaneAuthState::Unknown);
        assert_eq!(info.login_flow, Some(active_flow));
        let status = info.last_refresh_status.expect("refresh status");
        assert!(
            status.starts_with("ACP probe failed:"),
            "expected honest ACP failure diagnostic, got {status}"
        );
        assert!(!status.contains("Sign-in required"), "got {status}");
        assert!(
            !status.contains("alice@example.com"),
            "leaked email: {status}"
        );
        assert!(
            !status.contains("secret_tok_54321"),
            "leaked token: {status}"
        );
        assert!(
            status.contains("<email>"),
            "expected redacted email: {status}"
        );

        let logged = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(
            !logged.contains("login --status"),
            "must NEVER fall back to `agy login --status`; invocations={logged}"
        );

        // TimedOut case: still NEVER falls back to `agy login --status`.
        let _ = std::fs::remove_file(&marker);
        #[cfg(unix)]
        let fake_hang = write_unix_exec(
            tmp.path(),
            "fake-agy-hang",
            &format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\nsleep 10\n",
                marker_str.replace('\'', "'\\''")
            ),
        );
        #[cfg(windows)]
        let fake_hang = write_win_ps_shim(
            tmp.path(),
            "fake-agy-hang",
            &format!(
                "Add-Content -LiteralPath '{}' -Value ($args -join ' ')\nStart-Sleep -Seconds 10\n",
                marker_str.replace('\'', "''")
            ),
        );
        let mut overrides = BTreeMap::new();
        overrides.insert(
            PlaneId::antigravity_acp(),
            PlaneCliOverride {
                executable: Some(fake_hang),
                ..Default::default()
            },
        );
        updater.set_config(PlaneUpdaterConfig {
            overrides,
            only_overridden_planes: true,
            acp_probe_timeout: Some(Duration::from_millis(350)),
            ..Default::default()
        });
        updater.refresh_plane_models(Arc::clone(&log), Some(PlaneId::antigravity_acp()));
        let timeout_info = wait_for_refresh_done(
            &updater,
            &PlaneId::antigravity_acp(),
            Duration::from_secs(8),
        );
        assert_eq!(timeout_info.auth_state, PlaneAuthState::Unknown);
        let t_status = timeout_info.last_refresh_status.expect("timeout status");
        assert!(
            t_status.starts_with("ACP probe timed out after"),
            "expected honest timeout diagnostic, got {t_status}"
        );
        let logged_after = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(
            !logged_after.contains("login --status"),
            "must NEVER fall back to `agy login --status` on timeout; invocations={logged_after}"
        );
    }

    #[test]
    fn discovery_cache_and_plane_updates_stay_in_lockstep_across_auth_and_uninstall() {
        let updater = Arc::new(PlaneUpdater::new());
        let log = Arc::new(EventLog::new(
            skarn_protocol::CoreInstanceId::new("test-sync-lockstep").unwrap(),
        ));
        let pid = PlaneId::antigravity_acp();
        let sample_model = PlaneModelOptionDto {
            id: "gemini-4-hydrogen-high".into(),
            display_name: "Gemini 4 Hydrogen (High)".into(),
            description: None,
            base_id: Some("gemini-4-hydrogen".into()),
            effort: Some("high".into()),
            supported_efforts: Vec::new(),
            default_effort: None,
        };

        // Transition to Authenticated populates both PlaneDiscoveryCache and PlaneUpdateInfoDto.
        updater.apply_antigravity_probe_result(
            &log,
            &pid,
            crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                account_label: Some("Google AI Pro · Trial".into()),
                models: vec![sample_model.clone()],
                slash_commands: vec![skarn_protocol::PlaneSlashCommand {
                    name: "swarm".into(),
                    description: "Run parallel agents.".into(),
                    input_hint: Some("<goal>".into()),
                }],
            },
            Some(PlaneLoginFlowState::Idle),
        );
        let disc = updater.cached_discovery(&pid).expect("discovery populated");
        let dto = updater.update_for(&pid).expect("update dto populated");
        assert_eq!(disc.auth_state, PlaneAuthState::Authenticated);
        assert_eq!(dto.auth_state, PlaneAuthState::Authenticated);
        assert_eq!(disc.account_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(dto.account_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(disc.models, vec![sample_model.clone()]);
        assert_eq!(dto.available_models, vec![sample_model.clone()]);
        assert_eq!(disc.slash_commands.len(), 1);
        assert_eq!(dto.slash_commands.len(), 1);
        assert_eq!(dto.slash_commands[0].name, "swarm");

        // Empty slash_commands on an Authenticated refresh retain the cached non-empty list.
        updater.apply_antigravity_probe_result(
            &log,
            &pid,
            crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                account_label: Some("Google AI Pro · Trial".into()),
                models: vec![sample_model.clone()],
                slash_commands: Vec::new(),
            },
            None,
        );
        assert_eq!(
            updater.update_for(&pid).unwrap().slash_commands[0].name,
            "swarm"
        );

        // Live listener emits PlaneUpdatesChanged when set_slash_commands changes the cached list.
        updater.bind_event_log(Arc::clone(&log));
        updater.discovery_cache().set_slash_commands(
            &pid,
            vec![
                skarn_protocol::PlaneSlashCommand {
                    name: "swarm".into(),
                    description: "Run parallel agents.".into(),
                    input_hint: Some("<goal>".into()),
                },
                skarn_protocol::PlaneSlashCommand {
                    name: "boost".into(),
                    description: "Multi-agent orchestrator.".into(),
                    input_hint: None,
                },
            ],
        );
        let emitted = log.events_after(0);
        assert!(matches!(
            emitted.last().map(|e| &e.payload),
            Some(FrontendEvent::PlaneUpdatesChanged { updates })
                if updates
                    .get(&pid)
                    .is_some_and(|u| u.slash_commands.len() == 2 && u.slash_commands[1].name == "boost")
        ));

        // Direct discovery_cache mutation (e.g. ACP session/new) reflects immediately in snapshot().
        let second_model = PlaneModelOptionDto {
            id: "gemini-helium-medium".into(),
            display_name: "Gemini Helium (Medium)".into(),
            description: None,
            base_id: Some("gemini-helium".into()),
            effort: Some("medium".into()),
            supported_efforts: Vec::new(),
            default_effort: None,
        };
        updater.discovery_cache().replace(
            &pid,
            PlaneAuthState::Authenticated,
            Some("Google AI Pro · Trial".into()),
            vec![sample_model, second_model.clone()],
            Some("Loaded 2 models".into()),
        );
        let snap = updater.snapshot();
        let synced = snap.get(&pid).expect("synced entry");
        assert_eq!(synced.available_models.len(), 2);
        assert_eq!(synced.available_models[1], second_model);
        assert_eq!(synced.slash_commands.len(), 2);

        // Transition back to AuthRequired clears stale account_label, models, and slash_commands in both stores.
        updater.apply_antigravity_probe_result(
            &log,
            &pid,
            crate::plane_discovery::AgyAcpProbeResult::AuthRequired {
                reason: Some("expired".into()),
            },
            None,
        );
        let disc_after = updater.cached_discovery(&pid).expect("discovery retained");
        let dto_after = updater.update_for(&pid).expect("update retained");
        assert_eq!(disc_after.auth_state, PlaneAuthState::AuthRequired);
        assert_eq!(dto_after.auth_state, PlaneAuthState::AuthRequired);
        assert_eq!(disc_after.account_label, None);
        assert_eq!(dto_after.account_label, None);
        assert!(disc_after.models.is_empty());
        assert!(dto_after.available_models.is_empty());
        assert!(disc_after.slash_commands.is_empty());
        assert!(dto_after.slash_commands.is_empty());

        // Single-plane refresh of an uninstalled plane sets NotInstalled and clears discovery.
        updater.set_config(PlaneUpdaterConfig {
            only_overridden_planes: true,
            ..Default::default()
        });
        updater.refresh_plane_models(Arc::clone(&log), Some(pid.clone()));
        let uninstalled = wait_for_refresh_done(&updater, &pid, Duration::from_secs(5));
        assert_eq!(uninstalled.auth_state, PlaneAuthState::NotInstalled);
        assert_eq!(uninstalled.account_label, None);
        assert!(uninstalled.available_models.is_empty());
        assert!(uninstalled.slash_commands.is_empty());
        assert!(updater.cached_discovery(&pid).is_none());
    }
}
