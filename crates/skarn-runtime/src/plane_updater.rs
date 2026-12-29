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
    FrontendEvent, PlaneId, PlaneUpdateInfoDto, PlaneUpdateState, ProtocolErrorDto,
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

    fn update_command(
        &self,
        plane_id: &PlaneId,
        cli_exe: &Path,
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
        if let Some(dir) = candidate.parent() {
            if dir
                .join("node_modules")
                .join("@google")
                .join("gemini-cli")
                .join("package.json")
                .is_file()
            {
                return true;
            }
            if let Some(prefix) = dir.parent() {
                if prefix
                    .join("lib")
                    .join("node_modules")
                    .join("@google")
                    .join("gemini-cli")
                    .join("package.json")
                    .is_file()
                {
                    return true;
                }
            }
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

/// Manages non-blocking version checks and explicit one-click updates for
/// installed external coding plane CLIs.
pub struct PlaneUpdater {
    config: Mutex<PlaneUpdaterConfig>,
    updates: Mutex<BTreeMap<PlaneId, PlaneUpdateInfoDto>>,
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
            check_in_flight: Arc::new(AtomicBool::new(false)),
        }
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

    /// Re-discover installed external CLI planes and probe `<cli> --version` locally
    /// with zero outbound network requests (safe in `local_only` mode).
    pub fn probe_local_plane_versions(self: &Arc<Self>, log: Arc<EventLog>) {
        let updater = Arc::clone(self);
        let config = self
            .config
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        crate::async_rt::spawn(async move {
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

            let mut set = tokio::task::JoinSet::new();
            for (pid, exe) in discovered {
                let cfg = config.clone();
                set.spawn(async move {
                    let can_self_update = match pid.as_str() {
                        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
                            cfg.is_gemini_npm_updatable(&exe)
                        }
                        _ => true,
                    };
                    let version_args = cfg.version_args(&pid);
                    let extra_env = cfg.extra_env(&pid);
                    let env_refs: Vec<(&str, &str)> = extra_env
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    let cwd = std::env::temp_dir();
                    let installed = probe_installed_version(
                        &exe,
                        &version_args,
                        &cwd,
                        &env_refs,
                        cfg.probe_timeout,
                    )
                    .await;
                    (pid, installed, can_self_update)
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
                map.retain(|pid, info| {
                    installed_set.contains(pid) || info.state == PlaneUpdateState::Updating
                });
                for (pid, installed, can_self_update) in probed {
                    let prev = map.get(&pid).cloned();
                    if prev
                        .as_ref()
                        .is_some_and(|p| p.state == PlaneUpdateState::Updating)
                    {
                        continue;
                    }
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
                        },
                    );
                }
            }
            updater.emit_snapshot(&log);
        });
    }

    /// Return the current cached update map without touching the network or disk.
    pub fn snapshot(&self) -> BTreeMap<PlaneId, PlaneUpdateInfoDto> {
        self.updates
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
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
                let prev_len = map.len();
                map.retain(|pid, info| {
                    installed_set.contains(pid) || info.state == PlaneUpdateState::Updating
                });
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

            let mut set = tokio::task::JoinSet::new();
            for (pid, exe) in discovered {
                let cfg = config.clone();
                set.spawn(async move { check_single_plane(&cfg, pid, exe).await });
            }

            let mut results = Vec::new();
            while let Some(joined) = set.join_next().await {
                if let Ok(info) = joined {
                    results.push(info);
                }
            }

            {
                let mut map = updater.updates.lock().unwrap_or_else(|p| p.into_inner());
                for info in results {
                    if let Some(current) = map.get(&info.plane_id) {
                        if current.state == PlaneUpdateState::Updating {
                            continue;
                        }
                    }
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

        let (update_program, update_args) = match config.update_command(plane_id, &cli_exe) {
            Ok(pair) => pair,
            Err(manual_cmd) => {
                drop(guard);
                let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
                let prev = map.get(plane_id).cloned();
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
                    },
                );
                drop(map);
                self.emit_snapshot(&log);
                return Ok(());
            }
        };

        // Mark `Updating` before returning so the UI reflects progress immediately.
        let prev_info = {
            let mut map = self.updates.lock().unwrap_or_else(|p| p.into_inner());
            let prev = map.get(plane_id).cloned();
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
                },
            );
            prev
        };
        self.emit_snapshot(&log);

        let updater = Arc::clone(self);
        let target_plane_id = plane_id.clone();
        let engine_for_task = Arc::clone(engine);
        let extra_env = config.extra_env(&target_plane_id);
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

            let next_info = match run_bounded_cli_probe(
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
                },
            };

            updater
                .updates
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(target_plane_id, next_info);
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
) -> PlaneUpdateInfoDto {
    let checked_at = now_epoch_secs();
    let can_self_update = match plane_id.as_str() {
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => config.is_gemini_npm_updatable(&exe),
        _ => true,
    };
    let version_args = config.version_args(&plane_id);
    let extra_env = config.extra_env(&plane_id);
    let env_refs: Vec<(&str, &str)> = extra_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let cwd = std::env::temp_dir();

    // Never run `claude update` during checking — strictly `--version`.
    let installed_version =
        probe_installed_version(&exe, &version_args, &cwd, &env_refs, config.probe_timeout).await;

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
}
