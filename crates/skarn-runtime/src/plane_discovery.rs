//! Lightweight, off-thread local authentication probing and live model
//! discovery for external coding plane CLIs (`Antigravity`, `Claude Agent`,
//! `Codex`, `Gemini CLI`).
//!
//! Security & ToS invariants:
//! - Never reads, scrapes, copies, or proxies `~/.gemini` OAuth tokens or
//!   credential files (for Gemini CLI we only inspect env-var presence and
//!   file existence metadata, never contents).
//! - Runs strictly bounded local CLI probes (`login --status`, `auth status`,
//!   `login status`, `agy models`) with zero LLM token usage and never on the
//!   UI thread.
//! - Never returns `Authenticated` when an auth probe exits non-zero.
//! - Zero hardcoded legacy `Gemini 2.5` or `Claude 4.6` model slugs.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use skarn_protocol::{PlaneAuthState, PlaneId, PlaneModelOptionDto, PlaneSlashCommand};

use crate::cli_process::{
    looks_like_auth_error, run_bounded_cli_probe, sanitize_diagnostic_text, ManagedChild,
};

/// Maximum stdout/stderr bytes captured from auth/model CLI probes (64 KiB).
pub const MAX_DISCOVERY_PROBE_BYTES: usize = 64 * 1024;

/// Fast wall-clock timeout for lightweight local auth status probes.
pub const AUTH_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Generous wall-clock timeout for live CLI model listing (`agy models` takes ~6–8s cold).
pub const MODEL_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);

/// Legacy alias matching [`AUTH_PROBE_TIMEOUT`].
pub const DISCOVERY_PROBE_TIMEOUT: Duration = AUTH_PROBE_TIMEOUT;

/// Environment variables forcing `agy` to store and read tokens strictly inside
/// Skarn's isolated profile directory instead of Windows Credential Manager / OS keychain.
pub const AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
pub const AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV: &str = "AGY_ACP_FORCE_FILE_TOKEN_STORAGE";
pub const AGY_ACP_FORCE_FILE_STORAGE_ENV: &str = "AGY_ACP_FORCE_FILE_STORAGE";
pub const AGY_CLI_DISABLE_AUTO_UPDATE_ENV: &str = "AGY_CLI_DISABLE_AUTO_UPDATE";
pub const GEMINI_HOME_ENV: &str = "GEMINI_HOME";
pub const HOME_ENV: &str = "HOME";
pub const USERPROFILE_ENV: &str = "USERPROFILE";

/// Relative subdirectory name passed to `agy acp --app-data-dir` so Go's
/// `filepath.Join(geminiDir, appDataDir)` resolves cleanly to `<root>/app-data`
/// on Windows instead of producing malformed `<geminiDir>\C:\...` paths.
pub const AGY_ACP_APP_DATA_SUBDIR: &str = "app-data";

/// Relative subdirectory under `<skarn_app_data>/profiles/antigravity` used as a
/// synthetic `HOME`/`USERPROFILE` for isolated `agy usage --json` queries.
pub const AGY_USAGE_HOME_SUBDIR: &str = "usage-home";

/// Source token filename written by `agy acp --login` inside `app-data` and
/// expected under `<usage-home>/.gemini/antigravity-cli/`.
pub const AGY_OAUTH_TOKEN_FILE: &str = "antigravity-oauth-token";

/// Tiny non-secret metadata stamp recording source length and mtime nanos to avoid
/// redundant byte copies and token-refresh thrashing.
pub const AGY_USAGE_SOURCE_STAMP_FILE: &str = ".source-stamp";

/// Canonical Skarn-managed isolated Antigravity profile directories.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AntigravityProfilePaths {
    pub root: PathBuf,
    pub gemini_home: PathBuf,
    pub app_data_dir: PathBuf,
    pub usage_home: PathBuf,
}

/// Derive Skarn's isolated Antigravity profile directory layout under `skarn_app_data_dir`.
/// Strips any Windows verbatim (`\\?\`) prefix so downstream Go CLIs and shells receive clean paths.
pub fn antigravity_profile_paths(skarn_app_data_dir: &Path) -> AntigravityProfilePaths {
    let base = skarn_fs::strip_verbatim_path(skarn_app_data_dir);
    let root = base.join("profiles").join("antigravity");
    let gemini_home = root.join("gemini");
    let app_data_dir = root.join(AGY_ACP_APP_DATA_SUBDIR);
    let usage_home = root.join(AGY_USAGE_HOME_SUBDIR);
    AntigravityProfilePaths {
        root,
        gemini_home,
        app_data_dir,
        usage_home,
    }
}

fn set_owner_only_dir_perms(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

fn set_owner_only_file_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Source token path managed by `agy acp --login` inside Skarn's isolated profile.
/// Never read, log, or parse the contents of this file.
pub fn antigravity_source_token_path(paths: &AntigravityProfilePaths) -> PathBuf {
    paths.app_data_dir.join(AGY_OAUTH_TOKEN_FILE)
}

/// Target token path inside Skarn's isolated `usage-home` bridge directory.
pub fn antigravity_usage_home_token_path(paths: &AntigravityProfilePaths) -> PathBuf {
    paths
        .usage_home
        .join(".gemini")
        .join("antigravity-cli")
        .join(AGY_OAUTH_TOKEN_FILE)
}

/// Path to the non-secret source metadata fingerprint stored inside `usage-home`.
pub fn antigravity_usage_home_stamp_path(paths: &AntigravityProfilePaths) -> PathBuf {
    paths.usage_home.join(AGY_USAGE_SOURCE_STAMP_FILE)
}

fn source_metadata_fingerprint(meta: &std::fs::Metadata) -> String {
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}:{}\n", meta.len(), mtime_nanos)
}

/// Return the current source token metadata fingerprint (`len:mtime_nanos`) without
/// opening or reading the token file contents.
pub fn antigravity_source_token_fingerprint(paths: &AntigravityProfilePaths) -> Option<String> {
    let meta = std::fs::metadata(antigravity_source_token_path(paths)).ok()?;
    meta.is_file().then(|| source_metadata_fingerprint(&meta))
}

/// Synchronize `<profile>/app-data/antigravity-oauth-token` to
/// `<usage-home>/.gemini/antigravity-cli/antigravity-oauth-token` via raw byte copy
/// gated by a source-metadata fingerprint (file length + modified nanos).
///
/// - Never reads, parses, or logs token file contents.
/// - Never writes back to `app-data/antigravity-oauth-token`.
/// - Removes any stale copy and stamp in `usage-home` when the source token is absent
///   and returns `Ok(false)`.
/// - Skips re-copying when the source metadata fingerprint matches `<usage-home>/.source-stamp`
///   and the target file already exists (unless `force_resync` is `true`).
pub fn sync_antigravity_usage_home(
    paths: &AntigravityProfilePaths,
    force_resync: bool,
) -> io::Result<bool> {
    let source = antigravity_source_token_path(paths);
    let target = antigravity_usage_home_token_path(paths);
    let stamp = antigravity_usage_home_stamp_path(paths);

    let meta = match std::fs::metadata(&source) {
        Ok(m) if m.is_file() => m,
        Ok(_) => {
            remove_file_if_exists(&target)?;
            remove_file_if_exists(&stamp)?;
            return Ok(false);
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            remove_file_if_exists(&target)?;
            remove_file_if_exists(&stamp)?;
            return Ok(false);
        }
        Err(err) => return Err(err),
    };

    let fingerprint = source_metadata_fingerprint(&meta);
    if !force_resync
        && target.is_file()
        && std::fs::read_to_string(&stamp).ok().as_deref() == Some(fingerprint.as_str())
    {
        return Ok(true);
    }

    let gemini_dir = paths.usage_home.join(".gemini");
    let target_dir = gemini_dir.join("antigravity-cli");
    for dir in [&paths.usage_home, &gemini_dir, &target_dir] {
        std::fs::create_dir_all(dir)?;
        set_owner_only_dir_perms(dir);
    }

    std::fs::copy(&source, &target)?;
    set_owner_only_file_perms(&target);
    std::fs::write(&stamp, &fingerprint)?;
    set_owner_only_file_perms(&stamp);
    Ok(true)
}

/// Remove the `usage-home` bridge directory (stale token copy and metadata stamp).
pub fn clear_antigravity_usage_home(paths: &AntigravityProfilePaths) -> io::Result<()> {
    remove_file_if_exists(&antigravity_usage_home_token_path(paths))?;
    remove_file_if_exists(&antigravity_usage_home_stamp_path(paths))?;
    match std::fs::remove_dir_all(&paths.usage_home) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Ensure Skarn's isolated Antigravity profile directories exist with owner-only
/// permissions (`0o700`) on Unix.
pub fn ensure_antigravity_profile_dirs(paths: &AntigravityProfilePaths) -> io::Result<()> {
    for dir in [
        &paths.root,
        &paths.gemini_home,
        &paths.app_data_dir,
        &paths.usage_home,
    ] {
        std::fs::create_dir_all(dir)?;
        set_owner_only_dir_perms(dir);
    }
    Ok(())
}

/// Canonical isolated environment pairs injected into every `agy usage --json` probe.
pub fn antigravity_usage_home_env(paths: &AntigravityProfilePaths) -> Vec<(String, String)> {
    let usage_home = skarn_fs::display_path(&paths.usage_home);
    vec![
        (
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned(),
        ),
        (
            AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned(),
        ),
        (
            AGY_CLI_DISABLE_AUTO_UPDATE_ENV.to_owned(),
            "true".to_owned(),
        ),
        (HOME_ENV.to_owned(), usage_home.clone()),
        (USERPROFILE_ENV.to_owned(), usage_home),
    ]
}

/// Canonical isolated environment pairs injected into every `agy` subprocess Skarn launches.
pub fn antigravity_isolated_env(paths: &AntigravityProfilePaths) -> Vec<(String, String)> {
    let gemini = skarn_fs::display_path(&paths.gemini_home);
    vec![
        (
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned(),
        ),
        (
            AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned(),
        ),
        (AGY_ACP_FORCE_FILE_STORAGE_ENV.to_owned(), "1".to_owned()),
        (GEMINI_HOME_ENV.to_owned(), gemini),
    ]
}

/// Consistent `--gemini-dir` / `--app-data-dir` argv pair passed to every `agy acp` invocation.
///
/// Uses `paths.root` as `--gemini-dir` and the relative subdirectory name [`AGY_ACP_APP_DATA_SUBDIR`]
/// (`"app-data"`) as `--app-data-dir` because `agy acp` joins the two paths internally for logs
/// and runtime state (`<root>/app-data`).
pub fn antigravity_acp_profile_args(paths: &AntigravityProfilePaths) -> Vec<String> {
    vec![
        "--gemini-dir".to_owned(),
        skarn_fs::display_path(&paths.root),
        "--app-data-dir".to_owned(),
        AGY_ACP_APP_DATA_SUBDIR.to_owned(),
    ]
}

/// Merge `overrides` onto `base`, letting later entries override matching keys cleanly.
pub fn merge_env_overrides(
    mut base: Vec<(String, String)>,
    overrides: &[(String, String)],
) -> Vec<(String, String)> {
    for (k, v) in overrides {
        if let Some(existing) = base.iter_mut().find(|(ek, _)| ek == k) {
            existing.1 = v.clone();
        } else {
            base.push((k.clone(), v.clone()));
        }
    }
    base
}

/// UTF-8-safe truncation to at most `max_chars` Unicode scalar values (never slices raw bytes).
pub fn truncate_utf8_chars(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = input.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let mut trimmed: String = head.chars().take(max_chars.saturating_sub(1)).collect();
        trimmed.push('…');
        trimmed
    } else {
        head
    }
}

/// Canonical reasoning/thinking effort suffix tiers recognized in live model slugs.
const EFFORT_SUFFIXES: &[&str] = &["xhigh", "high", "medium", "low", "minimal", "max"];

/// Optional callback notified (outside the cache mutex) whenever a plane's
/// advertised slash commands change via [`PlaneDiscoveryCache::set_slash_commands`].
pub type DiscoveryChangeListener = std::sync::Arc<dyn Fn(&PlaneId) + Send + Sync>;

/// Thread-safe, zero-I/O cache of probed auth state, account label, and live discovered models
/// shared between `PlaneUpdater`, `AcpPlane`, and `SkarnRuntime::available_planes`.
#[derive(Default)]
pub struct PlaneDiscoveryCache {
    entries: Mutex<BTreeMap<PlaneId, CachedDiscovery>>,
    change_listener: Mutex<Option<DiscoveryChangeListener>>,
}

/// Maximum wait after `session/new` response for `available_commands_update`
/// (live `agy.exe 1.6.5` emits it ~62–78ms after `session/new`).
pub const ACP_COMMANDS_DRAIN_TIMEOUT: Duration = Duration::from_millis(600);

#[derive(Clone, Debug, Default)]
pub struct CachedDiscovery {
    pub auth_state: PlaneAuthState,
    pub account_label: Option<String>,
    pub models: Vec<PlaneModelOptionDto>,
    pub slash_commands: Vec<PlaneSlashCommand>,
    pub last_refresh_status: Option<String>,
}

/// Outcome of a lightweight local auth status probe (strictly secret-free).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AuthProbeResult {
    pub state: PlaneAuthState,
    pub account_label: Option<String>,
}

/// Honest outcome of a bounded live model discovery query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelProbeOutcome {
    Loaded(Vec<PlaneModelOptionDto>),
    TimedOut(Duration),
    Failed(String),
    Unsupported,
}

/// Combined outcome of probing isolated Antigravity auth + live models via unmodified `agy acp`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AgyAcpProbeResult {
    Authenticated {
        account_label: Option<String>,
        models: Vec<PlaneModelOptionDto>,
        slash_commands: Vec<PlaneSlashCommand>,
    },
    AuthRequired {
        reason: Option<String>,
    },
    TimedOut(Duration),
    /// The executable did not speak ACP JSON-RPC or exited before answering.
    ProtocolUnavailable {
        reason: Option<String>,
    },
}

/// Maximum character length for sanitized ACP probe / login diagnostics.
const MAX_PROBE_DIAGNOSTIC_CHARS: usize = 160;

/// Redact email-like tokens (`local@domain.tld`) so stderr/errors never leak personal addresses.
pub fn redact_emails(input: &str) -> String {
    let bytes = input.as_bytes();
    let is_email_local =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-');
    let is_email_domain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-');

    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            // Walk back over local part already copied into `out`.
            let mut local_start = out.len();
            while local_start > 0 && is_email_local(out.as_bytes()[local_start - 1]) {
                local_start -= 1;
            }
            let local_len = out.len() - local_start;
            // Walk forward over domain part.
            let mut dom_end = i + 1;
            while dom_end < bytes.len() && is_email_domain(bytes[dom_end]) {
                dom_end += 1;
            }
            let domain = &input[i + 1..dom_end];
            let trimmed_domain = domain.trim_end_matches('.');
            let has_tld = trimmed_domain.rsplit_once('.').is_some_and(|(host, tld)| {
                !host.is_empty() && tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
            });
            let preceded_by_scheme_sep =
                local_start >= 3 && &out[local_start - 3..local_start] == "://";
            if local_len > 0 && has_tld && !preceded_by_scheme_sep {
                out.truncate(local_start);
                out.push_str("<email>");
                let trailing_dots = domain.len() - trimmed_domain.len();
                i = dom_end - trailing_dots;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Sanitize and collapse an ACP probe diagnostic to a single safe line (redacts tokens and emails).
pub fn sanitize_probe_diagnostic(raw: &str) -> String {
    sanitize_login_diagnostic(raw, None)
}

/// Sanitize and collapse an OAuth login diagnostic to a single safe line
/// (redacts submitted OAuth codes, tokens, URL userinfo, and emails).
pub fn sanitize_login_diagnostic(raw: &str, submitted_code: Option<&str>) -> String {
    let scrubbed = match submitted_code.map(str::trim).filter(|s| !s.is_empty()) {
        Some(code) => raw.replace(code, "***"),
        None => raw.to_owned(),
    };
    let clean = redact_emails(&sanitize_diagnostic_text(&scrubbed));
    let first_line = clean
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    truncate_utf8_chars(first_line, MAX_PROBE_DIAGNOSTIC_CHARS)
}

/// Extract the sanitized tier name from an ACP `session/new` response
/// (`_meta.antigravity.tier.name`) without any generic fallback label.
pub fn extract_acp_tier_name(result: &Value) -> Option<String> {
    result
        .pointer("/_meta/antigravity/tier/name")
        .and_then(Value::as_str)
        .and_then(sanitize_account_label)
}

/// Extract a safe, non-secret display label from an ACP `session/new` response
/// (`_meta.antigravity.tier.name`), falling back to `"Google OAuth (isolated)"`.
pub fn extract_acp_account_label(result: &Value) -> Option<String> {
    extract_acp_tier_name(result).or_else(|| Some("Google OAuth (isolated)".to_owned()))
}

/// Parse an ACP `session/update` `available_commands_update` payload into
/// deduplicated [`PlaneSlashCommand`] entries (full replacement snapshot).
///
/// Accepts either the inner `update` object or the outer `params` object
/// (`{ sessionId, update: { ... } }`). Tolerates both v1 entries
/// (`name`, `description`, optional `input.hint`) and v2 entries
/// (`type: "command"`), ignoring entries with unknown non-empty `type` values.
/// Trims command names, strips any leading `/`, skips empty names, and
/// deduplicates case-insensitively keeping the first occurrence.
pub fn parse_available_commands_update(payload: &Value) -> Option<Vec<PlaneSlashCommand>> {
    let update = payload.get("update").unwrap_or(payload);
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("available_commands_update") {
        return None;
    }
    let arr = update.get("availableCommands").and_then(Value::as_array)?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(entry_type) = obj
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !entry_type.eq_ignore_ascii_case("command") {
                continue;
            }
        }
        let Some(raw_name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let name = raw_name.trim().trim_start_matches('/').trim();
        if name.is_empty() {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let input_hint = item
            .pointer("/input/hint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        out.push(PlaneSlashCommand {
            name: name.to_owned(),
            description,
            input_hint,
        });
    }
    Some(out)
}

/// Run a bounded, zero-LLM-token ACP JSON-RPC probe (`initialize` -> `session/new` ->
/// bounded `available_commands_update` drain -> `session/close`) against unmodified `agy acp`
/// using Skarn's isolated profile arguments and env.
///
/// Never reads credential files directly and tears down the child process tree cleanly on exit or timeout.
pub async fn probe_antigravity_acp(
    exe: &Path,
    profile_args: &[String],
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> AgyAcpProbeResult {
    probe_antigravity_acp_in_cwd(exe, profile_args, extra_env, None, timeout).await
}

/// Same as [`probe_antigravity_acp`], optionally scoping `session/new` to `workspace_cwd`
/// so repo-local `.agents/skills/*` commands are advertised as well.
pub async fn probe_antigravity_acp_in_cwd(
    exe: &Path,
    profile_args: &[String],
    extra_env: &[(&str, &str)],
    workspace_cwd: Option<&Path>,
    timeout: Duration,
) -> AgyAcpProbeResult {
    let mut args = Vec::with_capacity(1 + profile_args.len());
    args.push("acp".to_owned());
    args.extend(profile_args.iter().cloned());
    probe_antigravity_acp_with_session_result_in_cwd(exe, &args, extra_env, workspace_cwd, timeout)
        .await
        .0
}

/// Run a bounded, zero-LLM-token ACP JSON-RPC probe using caller-provided full `launch_args`
/// (e.g. `["acp", "--gemini-dir", ...]` for `agy`, or `["--gemini-dir", ...]` for `antigravity-acp`).
///
/// Returns both [`AgyAcpProbeResult`] and the raw `session/new` JSON result when authenticated so
/// callers can inspect `_meta.antigravity` tier/quota metadata without a second subprocess.
pub async fn probe_antigravity_acp_with_session_result(
    exe: &Path,
    launch_args: &[String],
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> (AgyAcpProbeResult, Option<Value>) {
    probe_antigravity_acp_with_session_result_in_cwd(exe, launch_args, extra_env, None, timeout)
        .await
}

/// Same as [`probe_antigravity_acp_with_session_result`], optionally scoping `session/new`
/// to `workspace_cwd` (falling back to the OS temp dir when `None` or missing).
pub async fn probe_antigravity_acp_with_session_result_in_cwd(
    exe: &Path,
    launch_args: &[String],
    extra_env: &[(&str, &str)],
    workspace_cwd: Option<&Path>,
    timeout: Duration,
) -> (AgyAcpProbeResult, Option<Value>) {
    use serde_json::json;
    use tokio::io::BufReader;

    use crate::cli_process::{
        canonical_cwd_path, canonical_cwd_string, finish_stderr_drain, parse_jsonrpc_frame,
        read_bounded_line, spawn_stderr_drain, write_json_line, BoundedLine, JsonRpcFrame,
        ManagedChild, StderrRing, MAX_STDIO_LINE_BYTES,
    };

    let raw_cwd = workspace_cwd
        .filter(|p| p.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let cwd = canonical_cwd_path(&raw_cwd);
    let cwd_str = canonical_cwd_string(&cwd);

    let mut child = match ManagedChild::spawn(exe, launch_args, &cwd, extra_env, true) {
        Ok(c) => c,
        Err(err) => {
            let reason = sanitize_probe_diagnostic(&format!("failed to start: {err}"));
            return (
                AgyAcpProbeResult::ProtocolUnavailable {
                    reason: (!reason.is_empty()).then_some(reason),
                },
                None,
            );
        }
    };
    let (stderr_ring, stderr_task) = match child.take_stderr() {
        Some(stderr) => spawn_stderr_drain(stderr),
        None => (StderrRing::new(), tokio::spawn(async {})),
    };
    let Some(mut stdin) = child.take_stdin() else {
        child.terminate_tree().await;
        let stderr_text = finish_stderr_drain(stderr_task, &stderr_ring).await;
        let clean = sanitize_probe_diagnostic(&stderr_text);
        return (
            AgyAcpProbeResult::ProtocolUnavailable {
                reason: Some(if clean.is_empty() {
                    "stdin pipe unavailable".to_owned()
                } else {
                    clean
                }),
            },
            None,
        );
    };
    let Some(stdout_raw) = child.take_stdout() else {
        drop(stdin);
        child.terminate_tree().await;
        let stderr_text = finish_stderr_drain(stderr_task, &stderr_ring).await;
        let clean = sanitize_probe_diagnostic(&stderr_text);
        return (
            AgyAcpProbeResult::ProtocolUnavailable {
                reason: Some(if clean.is_empty() {
                    "stdout pipe unavailable".to_owned()
                } else {
                    clean
                }),
            },
            None,
        );
    };
    let mut stdout = BufReader::new(stdout_raw);
    let mut line_buf = Vec::with_capacity(4096);

    let outcome = tokio::time::timeout(timeout, async {
        let init_msg = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": {
                    "name": "skarn",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        });
        if write_json_line(&mut stdin, &init_msg).await.is_err() {
            return (
                AgyAcpProbeResult::ProtocolUnavailable {
                    reason: Some("ACP stdin closed during initialize".to_owned()),
                },
                None,
            );
        }

        // Wait for initialize response (id == 1).
        loop {
            match read_bounded_line(&mut stdout, &mut line_buf, MAX_STDIO_LINE_BYTES).await {
                Ok(BoundedLine::Line(line)) => {
                    if let Ok(JsonRpcFrame::Response { id, error, .. }) = parse_jsonrpc_frame(&line)
                    {
                        if id.as_u64() == Some(1) {
                            if let Some(err) = error {
                                let clean = sanitize_probe_diagnostic(&err.message);
                                if err.code == -32000 || looks_like_auth_error(&err.message) {
                                    return (
                                        AgyAcpProbeResult::AuthRequired {
                                            reason: (!clean.is_empty()).then_some(clean),
                                        },
                                        None,
                                    );
                                }
                                return (
                                    AgyAcpProbeResult::ProtocolUnavailable {
                                        reason: (!clean.is_empty()).then_some(clean),
                                    },
                                    None,
                                );
                            }
                            break;
                        }
                    }
                }
                Ok(BoundedLine::Eof) => {
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: Some("process exited before initialize response".to_owned()),
                        },
                        None,
                    );
                }
                Ok(BoundedLine::TooLong(_)) => {
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: Some("ACP initialize response exceeded size limit".to_owned()),
                        },
                        None,
                    );
                }
                Err(err) => {
                    let clean = sanitize_probe_diagnostic(&err.to_string());
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: (!clean.is_empty()).then_some(clean),
                        },
                        None,
                    );
                }
            }
        }

        let new_msg = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": {
                "cwd": cwd_str,
                "mcpServers": [],
            }
        });
        if write_json_line(&mut stdin, &new_msg).await.is_err() {
            return (
                AgyAcpProbeResult::ProtocolUnavailable {
                    reason: Some("ACP stdin closed during session/new".to_owned()),
                },
                None,
            );
        }

        // Wait for session/new response (id == 2), capturing any early `available_commands_update`.
        let mut slash_commands: Vec<PlaneSlashCommand> = Vec::new();
        let mut saw_commands_update = false;
        let (session_res, sid_opt) = loop {
            match read_bounded_line(&mut stdout, &mut line_buf, MAX_STDIO_LINE_BYTES).await {
                Ok(BoundedLine::Line(line)) => match parse_jsonrpc_frame(&line) {
                    Ok(JsonRpcFrame::Notification { method, params })
                        if method == "session/update" =>
                    {
                        if let Some(cmds) = parse_available_commands_update(&params) {
                            saw_commands_update = true;
                            if !cmds.is_empty() || slash_commands.is_empty() {
                                slash_commands = cmds;
                            }
                        }
                    }
                    Ok(JsonRpcFrame::Response { id, result, error }) if id.as_u64() == Some(2) => {
                        if let Some(err) = error {
                            let clean = sanitize_probe_diagnostic(&err.message);
                            if err.code == -32000 || looks_like_auth_error(&err.message) {
                                return (
                                    AgyAcpProbeResult::AuthRequired {
                                        reason: (!clean.is_empty()).then_some(clean),
                                    },
                                    None,
                                );
                            }
                            return (
                                AgyAcpProbeResult::ProtocolUnavailable {
                                    reason: (!clean.is_empty()).then_some(clean),
                                },
                                None,
                            );
                        }
                        let res = result.unwrap_or(Value::Null);
                        let sid = res
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        break (res, sid);
                    }
                    _ => {}
                },
                Ok(BoundedLine::Eof) => {
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: Some("process exited before session/new response".to_owned()),
                        },
                        None,
                    );
                }
                Ok(BoundedLine::TooLong(_)) => {
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: Some("ACP session/new response exceeded size limit".to_owned()),
                        },
                        None,
                    );
                }
                Err(err) => {
                    let clean = sanitize_probe_diagnostic(&err.to_string());
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: (!clean.is_empty()).then_some(clean),
                        },
                        None,
                    );
                }
            }
        };

        // Drain post-`session/new` notifications briefly for `available_commands_update`,
        // returning immediately once it arrives (typically ~60–80ms on live `agy acp`).
        if !saw_commands_update {
            let drain_deadline = tokio::time::Instant::now() + ACP_COMMANDS_DRAIN_TIMEOUT;
            loop {
                let remaining =
                    drain_deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(
                    remaining,
                    read_bounded_line(&mut stdout, &mut line_buf, MAX_STDIO_LINE_BYTES),
                )
                .await
                {
                    Ok(Ok(BoundedLine::Line(line))) => {
                        if let Ok(JsonRpcFrame::Notification { method, params }) =
                            parse_jsonrpc_frame(&line)
                        {
                            if method == "session/update" {
                                if let Some(cmds) = parse_available_commands_update(&params) {
                                    slash_commands = cmds;
                                    break;
                                }
                            }
                        }
                    }
                    Ok(Ok(BoundedLine::TooLong(_))) => continue,
                    _ => break,
                }
            }
        }

        let models = session_res
            .get("models")
            .map(parse_acp_available_models)
            .unwrap_or_default();
        let account_label = extract_acp_account_label(&session_res);
        if let Some(sid) = sid_opt.as_deref() {
            let close_msg = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/close",
                "params": { "sessionId": sid },
            });
            let _ = tokio::time::timeout(
                Duration::from_millis(250),
                write_json_line(&mut stdin, &close_msg),
            )
            .await;
        }
        (
            AgyAcpProbeResult::Authenticated {
                account_label,
                models,
                slash_commands,
            },
            Some(session_res),
        )
    })
    .await;

    drop(stdin);
    drop(stdout);
    child.terminate_tree().await;
    let stderr_text = finish_stderr_drain(stderr_task, &stderr_ring).await;
    let stderr_reason = {
        let clean = sanitize_probe_diagnostic(&stderr_text);
        (!clean.is_empty()).then_some(clean)
    };

    match outcome {
        Ok((AgyAcpProbeResult::ProtocolUnavailable { reason }, _)) => {
            let final_reason = match (stderr_reason, reason) {
                (Some(stderr), _) => Some(stderr),
                (None, r) => r,
            };
            (
                AgyAcpProbeResult::ProtocolUnavailable {
                    reason: final_reason,
                },
                None,
            )
        }
        Ok(other) => other,
        Err(_) => (AgyAcpProbeResult::TimedOut(timeout), None),
    }
}

impl PlaneDiscoveryCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, plane_id: &PlaneId) -> Option<CachedDiscovery> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(plane_id)
            .cloned()
    }

    pub fn set_auth_state(&self, plane_id: &PlaneId, auth_state: PlaneAuthState) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(plane_id.clone()).or_default();
        entry.auth_state = auth_state;
        if matches!(
            auth_state,
            PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
        ) {
            entry.models.clear();
            entry.slash_commands.clear();
            entry.account_label = None;
        }
    }

    pub fn set_models(&self, plane_id: &PlaneId, models: Vec<PlaneModelOptionDto>) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(plane_id.clone()).or_default();
        if !models.is_empty() {
            entry.models = models;
        }
    }

    /// Register a listener invoked (outside the `entries` lock) whenever
    /// [`Self::set_slash_commands`] updates a plane's cached command list.
    pub fn set_change_listener(&self, listener: DiscoveryChangeListener) {
        *self
            .change_listener
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(listener);
    }

    /// Store a full replacement snapshot of advertised plane slash commands.
    /// Retains previously cached non-empty commands when an empty slice arrives
    /// (use `set_auth_state(AuthRequired | NotInstalled)` to clear on auth loss).
    pub fn set_slash_commands(&self, plane_id: &PlaneId, slash_commands: Vec<PlaneSlashCommand>) {
        if slash_commands.is_empty() {
            return;
        }
        let changed = {
            let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            let entry = map.entry(plane_id.clone()).or_default();
            if entry.slash_commands == slash_commands {
                false
            } else {
                entry.slash_commands = slash_commands;
                true
            }
        };
        if changed {
            let listener = self
                .change_listener
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(cb) = listener {
                cb(plane_id);
            }
        }
    }

    pub fn set_account_label(&self, plane_id: &PlaneId, account_label: Option<String>) {
        let cleaned = account_label.and_then(|s| sanitize_account_label(&s));
        if let Some(label) = cleaned {
            let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            let entry = map.entry(plane_id.clone()).or_default();
            if label != "Google OAuth (isolated)" || entry.account_label.is_none() {
                entry.account_label = Some(label);
            }
        }
    }

    pub fn replace(
        &self,
        plane_id: &PlaneId,
        auth_state: PlaneAuthState,
        account_label: Option<String>,
        models: Vec<PlaneModelOptionDto>,
        last_refresh_status: Option<String>,
    ) {
        self.replace_with_slash_commands(
            plane_id,
            auth_state,
            account_label,
            models,
            Vec::new(),
            last_refresh_status,
        );
    }

    pub fn replace_with_slash_commands(
        &self,
        plane_id: &PlaneId,
        auth_state: PlaneAuthState,
        account_label: Option<String>,
        models: Vec<PlaneModelOptionDto>,
        slash_commands: Vec<PlaneSlashCommand>,
        last_refresh_status: Option<String>,
    ) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let retained_cmds = if matches!(
            auth_state,
            PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
        ) {
            Vec::new()
        } else if !slash_commands.is_empty() {
            slash_commands
        } else {
            map.get(plane_id)
                .map(|prev| prev.slash_commands.clone())
                .unwrap_or_default()
        };
        map.insert(
            plane_id.clone(),
            CachedDiscovery {
                auth_state,
                account_label,
                models,
                slash_commands: retained_cmds,
                last_refresh_status,
            },
        );
    }

    pub fn remove(&self, plane_id: &PlaneId) {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(plane_id);
    }

    pub fn clear_missing(&self, installed: &BTreeSet<PlaneId>) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        map.retain(|pid, _| installed.contains(pid));
    }
}

/// Strip ANSI escape sequences (`ESC [ ... letter`) from CLI output.
pub fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
                continue;
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Split a trailing effort tier suffix (`-low`, `-medium`, `-high`, `-xhigh`, `-minimal`, `-max`)
/// from a live model slug such as `gemini-4-hydrogen-high` or `claude-sonnet-5-5-xhigh`.
pub fn split_model_effort_slug(slug: &str) -> (Option<String>, Option<String>) {
    let lower = slug.to_ascii_lowercase();
    for &effort in EFFORT_SUFFIXES {
        let suffix = format!("-{effort}");
        if lower.ends_with(&suffix) && slug.len() > suffix.len() {
            let cut = slug.len() - suffix.len();
            if slug.is_char_boundary(cut) {
                let base = &slug[..cut];
                if !base.is_empty() && !base.ends_with('-') {
                    return (Some(base.to_owned()), Some(effort.to_owned()));
                }
            }
        }
    }
    (None, None)
}

/// Convert a model slug (or base family slug) into a clean human-readable display name.
///
/// Examples:
/// - `gemini-4-hydrogen` -> `Gemini 4 Hydrogen`
/// - `claude-sonnet-5-5` -> `Claude Sonnet 5.5`
/// - `claude-opus-5-5` -> `Claude Opus 5.5`
/// - `gemini-pro-orchestrator` -> `Gemini Pro Orchestrator`
pub fn humanize_model_slug(slug: &str) -> String {
    let trimmed = slug.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = trimmed.split('-').filter(|p| !p.is_empty()).collect();
    let mut out: Vec<String> = Vec::with_capacity(parts.len());
    let mut i = 0;
    while i < parts.len() {
        let part = parts[i];
        let lower = part.to_ascii_lowercase();
        // Join consecutive single/double-digit version tokens like `5`, `5` -> `5.5`.
        if part.bytes().all(|b| b.is_ascii_digit())
            && i + 1 < parts.len()
            && parts[i + 1].bytes().all(|b| b.is_ascii_digit())
            && out.last().is_some_and(|prev| {
                let pl = prev.to_ascii_lowercase();
                pl == "sonnet" || pl == "opus" || pl == "haiku" || pl == "claude" || pl == "gemini"
            })
        {
            out.push(format!("{part}.{}", parts[i + 1]));
            i += 2;
            continue;
        }
        let formatted = match lower.as_str() {
            "gpt" => "GPT".to_owned(),
            "ai" => "AI".to_owned(),
            "xhigh" => "XHigh".to_owned(),
            other => {
                let mut cs = other.chars();
                match cs.next() {
                    Some(first) => {
                        let mut s = first.to_uppercase().to_string();
                        s.push_str(cs.as_str());
                        s
                    }
                    None => String::new(),
                }
            }
        };
        out.push(formatted);
        i += 1;
    }
    out.join(" ")
}

fn is_valid_model_slug_token(token: &str) -> bool {
    if token.len() < 3 || token.len() > 128 {
        return false;
    }
    if token.starts_with('-') || token.ends_with('-') || token.contains('/') {
        return false;
    }
    let lower = token.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "model"
            | "models"
            | "id"
            | "slug"
            | "name"
            | "description"
            | "available"
            | "default"
            | "tier"
            | "effort"
            | "status"
            | "error"
            | "warning"
            | "usage"
            | "none"
    ) {
        return false;
    }
    // Real model slugs contain ASCII alphanumerics, '-', '_', or '.', and either a
    // known family prefix or at least one hyphen with alphanumeric segments.
    let valid_chars = token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_chars {
        return false;
    }
    lower.starts_with("gemini-")
        || lower.starts_with("claude-")
        || lower.starts_with("gpt-")
        || lower.starts_with("o1-")
        || lower.starts_with("o3-")
        || lower.starts_with("o4-")
        || lower.starts_with("codex-")
        || (token.contains('-') && token.bytes().any(|b| b.is_ascii_digit()))
}

fn model_option_from_raw(
    id: &str,
    explicit_name: Option<&str>,
    description: Option<&str>,
) -> PlaneModelOptionDto {
    let clean_id = id.trim();
    let (base_id, effort) = split_model_effort_slug(clean_id);
    let display_name = explicit_name
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(clean_id))
        .map(str::to_owned)
        .unwrap_or_else(|| humanize_model_slug(base_id.as_deref().unwrap_or(clean_id)));
    let description = description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    PlaneModelOptionDto {
        id: clean_id.to_owned(),
        display_name,
        description,
        base_id,
        effort,
        supported_efforts: Vec::new(),
        default_effort: None,
    }
}

/// Parse ACP `session/new` `result.models.availableModels` JSON array into
/// deduplicated [`PlaneModelOptionDto`] entries.
pub fn parse_acp_available_models(val: &Value) -> Vec<PlaneModelOptionDto> {
    let arr = val
        .as_array()
        .or_else(|| val.get("availableModels").and_then(Value::as_array))
        .or_else(|| val.get("models").and_then(Value::as_array));
    let Some(arr) = arr else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in arr {
        let opt = if let Some(s) = item.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                continue;
            }
            model_option_from_raw(trimmed, None, None)
        } else if let Some(obj) = item.as_object() {
            let Some(id) = obj
                .get("modelId")
                .or_else(|| obj.get("id"))
                .or_else(|| obj.get("slug"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = obj
                .get("name")
                .or_else(|| obj.get("displayName"))
                .or_else(|| obj.get("display_name"))
                .and_then(Value::as_str);
            let desc = obj.get("description").and_then(Value::as_str);
            model_option_from_raw(id, name, desc)
        } else {
            continue;
        };
        if seen.insert(opt.id.to_ascii_lowercase()) {
            out.push(opt);
        }
    }
    out
}

/// Parse stdout emitted by `<resolved_agy> models` into deduplicated
/// [`PlaneModelOptionDto`] entries with `base_id` + `effort` grouping metadata.
///
/// Supports JSON (`[...]`, `{"models": [...]}`), pipe tables, whitespace-separated
/// columns, bulleted lists, and plain slug-per-line formats. Ignores headers,
/// dividers, ANSI escape codes, and non-model prose.
pub fn parse_agy_models_output(stdout: &str) -> Vec<PlaneModelOptionDto> {
    let cleaned = strip_ansi_codes(stdout);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if (trimmed.starts_with('[') || trimmed.starts_with('{'))
        && serde_json::from_str::<Value>(trimmed).is_ok()
    {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            let parsed = parse_acp_available_models(&val);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }

    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw_line in trimmed.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // Skip ASCII/Unicode divider lines (`---`, `===`, `───`).
        if line
            .chars()
            .all(|c| matches!(c, '-' | '=' | '+' | '|' | '─' | '┼' | ' '))
        {
            continue;
        }
        // Strip leading bullet / current-selection markers.
        for prefix in ["*", "•", "-", ">", "→"] {
            if let Some(rest) = line.strip_prefix(prefix) {
                let candidate = rest.trim_start();
                if !candidate.is_empty() && candidate.len() < line.len() {
                    line = candidate;
                    break;
                }
            }
        }

        // Split pipe-delimited table rows or multi-space columns.
        let (slug_raw, label_raw, desc_raw) = if line.contains('|') {
            let cols: Vec<&str> = line
                .split('|')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect();
            if cols.is_empty() {
                continue;
            }
            (cols[0], cols.get(1).copied(), cols.get(2).copied())
        } else if line.contains('\t') {
            let cols: Vec<&str> = line
                .split('\t')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect();
            if cols.is_empty() {
                continue;
            }
            (cols[0], cols.get(1).copied(), cols.get(2).copied())
        } else {
            let mut parts = line.split_whitespace();
            let first = match parts.next() {
                Some(f) => f,
                None => continue,
            };
            let rest = line.strip_prefix(first).unwrap_or("").trim();
            let label = if rest.is_empty() {
                None
            } else {
                // Strip trailing `(default)` tag for cleaner display labels.
                let cleaned_rest = rest
                    .replace("(default)", "")
                    .replace("(current)", "")
                    .trim()
                    .to_owned();
                if cleaned_rest.is_empty() {
                    None
                } else {
                    Some(cleaned_rest)
                }
            };
            let slug =
                first.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | ':' | ';'));
            if !is_valid_model_slug_token(slug) {
                continue;
            }
            let opt = model_option_from_raw(slug, label.as_deref(), None);
            if seen.insert(opt.id.to_ascii_lowercase()) {
                out.push(opt);
            }
            continue;
        };

        let slug = slug_raw.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | ':' | ';'));
        if !is_valid_model_slug_token(slug) {
            continue;
        }
        let clean_label = label_raw
            .map(|s| {
                s.replace("(default)", "")
                    .replace("(current)", "")
                    .trim()
                    .to_owned()
            })
            .filter(|s| !s.is_empty());
        let opt = model_option_from_raw(slug, clean_label.as_deref(), desc_raw);
        if seen.insert(opt.id.to_ascii_lowercase()) {
            out.push(opt);
        }
    }
    out
}

/// Evaluate `agy login --status` exit code strictly:
/// exit `0` => `Authenticated`, non-zero => `AuthRequired`, spawn/timeout => `Unknown`.
pub fn classify_agy_auth_probe(exit_code: Option<i32>, timed_out: bool) -> PlaneAuthState {
    if timed_out {
        return PlaneAuthState::Unknown;
    }
    match exit_code {
        Some(0) => PlaneAuthState::Authenticated,
        Some(_) => PlaneAuthState::AuthRequired,
        None => PlaneAuthState::Unknown,
    }
}

/// Evaluate `claude auth status` output & exit code.
pub fn classify_claude_auth_probe(
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: &str,
    stderr: &str,
) -> PlaneAuthState {
    if timed_out {
        return PlaneAuthState::Unknown;
    }
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if let Ok(val) = serde_json::from_str::<Value>(stdout.trim()) {
        if let Some(logged_in) = val.get("loggedIn").and_then(Value::as_bool) {
            return if logged_in {
                PlaneAuthState::Authenticated
            } else {
                PlaneAuthState::AuthRequired
            };
        }
    }
    if lower.contains("\"loggedin\":false")
        || lower.contains("\"loggedin\": false")
        || lower.contains("not logged in")
        || lower.contains("not authenticated")
        || lower.contains("please log in")
        || looks_like_auth_error(&combined)
    {
        return PlaneAuthState::AuthRequired;
    }
    match exit_code {
        Some(0) => PlaneAuthState::Authenticated,
        Some(_) => PlaneAuthState::AuthRequired,
        None => PlaneAuthState::Unknown,
    }
}

/// Evaluate `codex login status` output & exit code.
pub fn classify_codex_auth_probe(
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: &str,
    stderr: &str,
) -> PlaneAuthState {
    if timed_out {
        return PlaneAuthState::Unknown;
    }
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if lower.contains("not logged in")
        || lower.contains("logged out")
        || lower.contains("sign in required")
        || looks_like_auth_error(&combined)
    {
        return PlaneAuthState::AuthRequired;
    }
    match exit_code {
        Some(0) => PlaneAuthState::Authenticated,
        Some(_) => PlaneAuthState::AuthRequired,
        None => PlaneAuthState::Unknown,
    }
}

/// Maximum character length for displayed safe `account_label` values.
const MAX_ACCOUNT_LABEL_CHARS: usize = 64;

/// Strictly sanitize a candidate display identity so tokens, API keys (even masked
/// `sk-...` fragments), JWTs, bearer headers, and control characters never appear in UI.
pub fn sanitize_account_label(raw: &str) -> Option<String> {
    let collapsed: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = collapsed
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches('.')
        .trim()
        .to_owned();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    const FORBIDDEN_NEEDLES: &[&str] = &[
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "eyj",
        "ya29.",
        "aiza",
        "bearer ",
        "authorization:",
        "access_token",
        "refresh_token",
        "token=",
        "api_key=",
        "apikey=",
        "secret=",
        "password=",
        "***",
    ];
    if FORBIDDEN_NEEDLES.iter().any(|n| lower.contains(n)) {
        return None;
    }
    Some(truncate_utf8_chars(&trimmed, MAX_ACCOUNT_LABEL_CHARS))
}

fn extract_signed_in_prefix_label(output: &str) -> Option<String> {
    for raw_line in output.lines() {
        let line = raw_line.trim();
        let lower = line.to_ascii_lowercase();
        for prefix in ["signed in as ", "logged in as "] {
            if lower.starts_with(prefix) && line.len() > prefix.len() {
                if let Some(after) = line
                    .chars()
                    .skip(prefix.chars().count())
                    .collect::<String>()
                    .split(" - ")
                    .next()
                {
                    if let Some(clean) = sanitize_account_label(after) {
                        return Some(clean);
                    }
                }
            }
        }
    }
    None
}

/// Extract a safe, non-secret display identity from `agy login --status` output
/// (e.g. `"Signed in as user@example.com (Google OAuth)."`).
pub fn extract_agy_account_label(stdout: &str, stderr: &str) -> Option<String> {
    extract_signed_in_prefix_label(stdout).or_else(|| extract_signed_in_prefix_label(stderr))
}

/// Extract a safe, non-secret display identity from `claude auth status` output
/// (JSON fields `email`, `orgName`, `subscriptionType`, or clean auth method fallback).
pub fn extract_claude_account_label(stdout: &str, stderr: &str) -> Option<String> {
    if let Ok(val) = serde_json::from_str::<Value>(stdout.trim()) {
        if val.get("loggedIn").and_then(Value::as_bool) == Some(false) {
            return None;
        }
        let email = val
            .get("email")
            .or_else(|| val.get("accountEmail"))
            .and_then(Value::as_str)
            .and_then(sanitize_account_label);
        let org = val
            .get("orgName")
            .or_else(|| val.get("organization"))
            .or_else(|| val.get("org"))
            .and_then(Value::as_str)
            .and_then(sanitize_account_label);
        let tier = val
            .get("subscriptionType")
            .or_else(|| val.get("plan"))
            .and_then(Value::as_str)
            .and_then(sanitize_account_label);

        let mut parts: Vec<String> = Vec::new();
        if let Some(e) = email {
            parts.push(e);
        }
        if let Some(o) = org {
            if !parts.iter().any(|p| p.eq_ignore_ascii_case(&o)) {
                parts.push(o);
            }
        }
        if let Some(t) = tier {
            parts.push(t);
        }
        if !parts.is_empty() {
            return sanitize_account_label(&parts.join(" · "));
        }

        if let Some(method) = val.get("authMethod").and_then(Value::as_str) {
            let method_label = match method.trim().to_ascii_lowercase().as_str() {
                "oauth_token" | "oauth" => Some("OAuth".to_owned()),
                "api_key" | "apikey" => Some("API key configured".to_owned()),
                other => sanitize_account_label(other),
            };
            if let Some(label) = method_label {
                let provider = val
                    .get("apiProvider")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("firstParty"))
                    .and_then(sanitize_account_label);
                return match provider {
                    Some(p) => sanitize_account_label(&format!("{label} · {p}")),
                    None => Some(label),
                };
            }
        }
        if val.get("apiKeySource").and_then(Value::as_str).is_some() {
            return Some("API key configured".to_owned());
        }
    }
    extract_signed_in_prefix_label(stdout).or_else(|| extract_signed_in_prefix_label(stderr))
}

/// Extract a safe, non-secret display identity from `codex login status` output.
/// Strictly strips masked key fragments (`API key configured - sk-...` -> `"API key configured"`).
pub fn extract_codex_account_label(stdout: &str, stderr: &str) -> Option<String> {
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if lower.contains("not logged in")
        || lower.contains("logged out")
        || lower.contains("sign in required")
    {
        return None;
    }
    if lower.contains("api key configured")
        || lower.contains("logged in using api key")
        || lower.contains("using an api key")
        || lower.contains("using api key")
    {
        return Some("API key configured".to_owned());
    }
    if let Some(prefixed) = extract_signed_in_prefix_label(&combined) {
        return Some(prefixed);
    }
    if lower.contains("chatgpt") {
        let email = combined
            .split_whitespace()
            .find(|tok| tok.contains('@') && !tok.contains("://"))
            .map(|tok| tok.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '.' | '<' | '>')))
            .and_then(sanitize_account_label);
        return match email {
            Some(e) => sanitize_account_label(&format!("{e} (ChatGPT)")),
            None => Some("ChatGPT".to_owned()),
        };
    }
    None
}

/// Probe Gemini CLI local credential *presence* ONLY (never reads or parses file contents)
/// and return a metadata-only label.
pub fn probe_gemini_local_auth_presence_with_label() -> AuthProbeResult {
    if std::env::var_os("GEMINI_API_KEY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("GOOGLE_API_KEY").is_some_and(|v| !v.is_empty())
    {
        return AuthProbeResult {
            state: PlaneAuthState::Authenticated,
            account_label: Some("API key configured".to_owned()),
        };
    }
    if let Some(home) = dirs_home_dir() {
        if home.join(".gemini").join("oauth_creds.json").is_file() {
            return AuthProbeResult {
                state: PlaneAuthState::Authenticated,
                account_label: Some("Google OAuth".to_owned()),
            };
        }
    }
    AuthProbeResult {
        state: PlaneAuthState::AuthRequired,
        account_label: None,
    }
}

/// Probe Gemini CLI local credential *presence* ONLY (never reads or parses file contents).
pub fn probe_gemini_local_auth_presence() -> PlaneAuthState {
    probe_gemini_local_auth_presence_with_label().state
}

fn dirs_home_dir() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(std::path::PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(std::path::PathBuf::from)
    }
}

/// Verified Claude Code `--effort <level>` tiers from `claude --help`.
pub const CLAUDE_SUPPORTED_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
/// Balanced default effort tier for Claude Code aliases when no preference is stored.
pub const CLAUDE_DEFAULT_EFFORT: &str = "medium";

fn claude_supported_efforts() -> Vec<String> {
    CLAUDE_SUPPORTED_EFFORTS
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

fn sanitize_discovered_effort(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return None;
    }
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphanumeric() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn parse_codex_reasoning_efforts(
    obj: &serde_json::Map<String, Value>,
) -> (Vec<String>, Option<String>) {
    let mut supported: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    if let Some(arr) = obj
        .get("supportedReasoningEfforts")
        .or_else(|| obj.get("supported_reasoning_efforts"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let raw = item.as_str().or_else(|| {
                item.as_object().and_then(|entry| {
                    entry
                        .get("reasoningEffort")
                        .or_else(|| entry.get("reasoning_effort"))
                        .or_else(|| entry.get("effort"))
                        .or_else(|| entry.get("value"))
                        .and_then(Value::as_str)
                })
            });
            if let Some(clean) = raw.and_then(sanitize_discovered_effort) {
                if seen.insert(clean.clone()) {
                    supported.push(clean);
                }
            }
        }
    }
    let default_effort = obj
        .get("defaultReasoningEffort")
        .or_else(|| obj.get("default_reasoning_effort"))
        .and_then(Value::as_str)
        .and_then(sanitize_discovered_effort)
        .filter(|d| supported.is_empty() || supported.iter().any(|s| s == d));
    (supported, default_effort)
}

/// Evergreen official CLI aliases for planes without a standalone token-free
/// model-listing command (Claude Agent only; zero hardcoded legacy version pins).
///
/// Matches the official aliases documented by `claude --help` (`fable`, `opus`,
/// `sonnet`, `haiku`, `opusplan`) and verified `--effort` levels
/// (`low`, `medium`, `high`, `xhigh`, `max`).
pub fn evergreen_plane_model_aliases(plane_id: &PlaneId) -> Vec<PlaneModelOptionDto> {
    match plane_id.as_str() {
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => {
            let efforts = claude_supported_efforts();
            let default_effort = Some(CLAUDE_DEFAULT_EFFORT.to_owned());
            vec![
                PlaneModelOptionDto {
                    id: "sonnet".to_owned(),
                    display_name: "Claude Sonnet (latest)".to_owned(),
                    description: Some("CLI alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts.clone(),
                    default_effort: default_effort.clone(),
                },
                PlaneModelOptionDto {
                    id: "opus".to_owned(),
                    display_name: "Claude Opus (latest)".to_owned(),
                    description: Some("CLI alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts.clone(),
                    default_effort: default_effort.clone(),
                },
                PlaneModelOptionDto {
                    id: "haiku".to_owned(),
                    display_name: "Claude Haiku (latest)".to_owned(),
                    description: Some("CLI alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts.clone(),
                    default_effort: default_effort.clone(),
                },
                PlaneModelOptionDto {
                    id: "fable".to_owned(),
                    display_name: "Claude Fable (latest)".to_owned(),
                    description: Some("CLI alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts.clone(),
                    default_effort: default_effort.clone(),
                },
                PlaneModelOptionDto {
                    id: "opusplan".to_owned(),
                    display_name: "Claude Opus Plan (Opus → Sonnet)".to_owned(),
                    description: Some("Hybrid alias".to_owned()),
                    base_id: None,
                    effort: None,
                    supported_efforts: efforts,
                    default_effort,
                },
            ]
        }
        _ => Vec::new(),
    }
}

/// Parse a Codex App Server `model/list` JSON-RPC response payload.
/// Accepts both `result.data` (OpenAI Codex protocol) and `result.models`.
pub fn parse_codex_models_response(val: &Value) -> Vec<PlaneModelOptionDto> {
    let container = val.get("result").unwrap_or(val);
    let items = container
        .get("data")
        .or_else(|| container.get("models"))
        .and_then(Value::as_array);
    let Some(arr) = items else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if obj.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let raw_id = obj
            .get("id")
            .or_else(|| obj.get("model"))
            .or_else(|| obj.get("modelId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if raw_id.is_empty() || raw_id.len() > 128 || raw_id.starts_with('-') {
            continue;
        }
        if !seen.insert(raw_id.to_ascii_lowercase()) {
            continue;
        }
        let explicit_name = obj
            .get("displayName")
            .or_else(|| obj.get("display_name"))
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let (base_id, effort) = split_model_effort_slug(raw_id);
        let (supported_efforts, default_effort) = parse_codex_reasoning_efforts(obj);
        let display_name = explicit_name
            .map(str::to_owned)
            .unwrap_or_else(|| humanize_model_slug(base_id.as_deref().unwrap_or(raw_id)));
        out.push(PlaneModelOptionDto {
            id: raw_id.to_owned(),
            display_name,
            description,
            base_id,
            effort,
            supported_efforts,
            default_effort,
        });
    }
    out
}

/// Run a bounded, token-free local auth probe returning both auth state and safe display identity.
pub async fn probe_plane_auth_state_with_label(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> AuthProbeResult {
    let cwd = std::env::temp_dir();
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
            let args = vec!["login".to_owned(), "--status".to_owned()];
            match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => {
                    let state = classify_agy_auth_probe(out.exit_code, out.timed_out);
                    let account_label = if state == PlaneAuthState::Authenticated {
                        extract_agy_account_label(&out.stdout, &out.stderr)
                    } else {
                        None
                    };
                    AuthProbeResult {
                        state,
                        account_label,
                    }
                }
                Err(_) => AuthProbeResult {
                    state: PlaneAuthState::Unknown,
                    account_label: None,
                },
            }
        }
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => {
            let args = vec!["auth".to_owned(), "status".to_owned()];
            match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => {
                    let state = classify_claude_auth_probe(
                        out.exit_code,
                        out.timed_out,
                        &out.stdout,
                        &out.stderr,
                    );
                    let account_label = if state == PlaneAuthState::Authenticated {
                        extract_claude_account_label(&out.stdout, &out.stderr)
                    } else {
                        None
                    };
                    AuthProbeResult {
                        state,
                        account_label,
                    }
                }
                Err(_) => AuthProbeResult {
                    state: PlaneAuthState::Unknown,
                    account_label: None,
                },
            }
        }
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => {
            let args = vec!["login".to_owned(), "status".to_owned()];
            match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => {
                    let state = classify_codex_auth_probe(
                        out.exit_code,
                        out.timed_out,
                        &out.stdout,
                        &out.stderr,
                    );
                    let account_label = if state == PlaneAuthState::Authenticated {
                        extract_codex_account_label(&out.stdout, &out.stderr)
                    } else {
                        None
                    };
                    AuthProbeResult {
                        state,
                        account_label,
                    }
                }
                Err(_) => AuthProbeResult {
                    state: PlaneAuthState::Unknown,
                    account_label: None,
                },
            }
        }
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => probe_gemini_local_auth_presence_with_label(),
        _ => AuthProbeResult {
            state: PlaneAuthState::Unknown,
            account_label: None,
        },
    }
}

/// Run a bounded, token-free local auth probe for `plane_id`.
pub async fn probe_plane_auth_state(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> PlaneAuthState {
    probe_plane_auth_state_with_label(plane_id, exe, extra_env, timeout)
        .await
        .state
}

/// Run a bounded, token-free live model list query returning an honest outcome
/// (distinguishing timeout, CLI stderr failure, empty output, and loaded models).
pub async fn probe_plane_models_detailed(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> ModelProbeOutcome {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
            let cwd = std::env::temp_dir();
            let args = vec!["models".to_owned()];
            let out = match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => out,
                Err(err) => {
                    return ModelProbeOutcome::Failed(truncate_utf8_chars(
                        &sanitize_diagnostic_text(&format!("Model refresh failed: {err}")),
                        120,
                    ));
                }
            };
            if out.timed_out {
                return ModelProbeOutcome::TimedOut(timeout);
            }
            if !out.success {
                let raw = if !out.stderr.trim().is_empty() {
                    out.stderr.as_str()
                } else {
                    out.stdout.as_str()
                };
                let sanitized = sanitize_diagnostic_text(raw);
                let first_line = sanitized
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("");
                let msg = if !first_line.is_empty() {
                    truncate_utf8_chars(first_line, 120)
                } else if let Some(code) = out.exit_code {
                    format!("Model refresh failed (exit {code})")
                } else {
                    "Model refresh failed".to_owned()
                };
                return ModelProbeOutcome::Failed(msg);
            }
            let parsed = parse_agy_models_output(&out.stdout);
            if parsed.is_empty() {
                ModelProbeOutcome::Failed("No models returned".to_owned())
            } else {
                ModelProbeOutcome::Loaded(parsed)
            }
        }
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => {
            probe_codex_app_server_models(exe, extra_env, timeout).await
        }
        _ => ModelProbeOutcome::Unsupported,
    }
}

/// Probe Codex App Server's token-free `model/list` JSON-RPC endpoint with a
/// strict wall-clock deadline and guaranteed child-tree teardown.
async fn probe_codex_app_server_models(
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> ModelProbeOutcome {
    let cwd = std::env::temp_dir();
    let args = vec!["app-server".to_owned()];
    let mut child = match ManagedChild::spawn(exe, &args, &cwd, extra_env, true) {
        Ok(c) => c,
        Err(err) => {
            return ModelProbeOutcome::Failed(truncate_utf8_chars(
                &sanitize_diagnostic_text(&format!("Codex model probe failed: {err}")),
                120,
            ));
        }
    };
    let (Some(mut stdin), Some(stdout)) = (child.take_stdin(), child.take_stdout()) else {
        child.terminate_tree().await;
        return ModelProbeOutcome::Failed("Codex stdio pipes unavailable".to_owned());
    };
    let mut reader = tokio::io::BufReader::new(stdout);
    let mut buf = Vec::new();
    let deadline = tokio::time::Instant::now() + timeout;

    let init_frame = format!(
        "{}\n",
        serde_json::json!({
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "skarn", "title": "Skarn", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": false }
            }
        })
    );
    if tokio::io::AsyncWriteExt::write_all(&mut stdin, init_frame.as_bytes())
        .await
        .is_err()
        || tokio::io::AsyncWriteExt::flush(&mut stdin).await.is_err()
    {
        child.terminate_tree().await;
        return ModelProbeOutcome::Failed("Failed to initialize Codex model probe".to_owned());
    }

    let mut initialized = false;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(
            remaining,
            crate::cli_process::read_bounded_line(&mut reader, &mut buf, MAX_DISCOVERY_PROBE_BYTES),
        )
        .await
        {
            Err(_) => {
                child.terminate_tree().await;
                return ModelProbeOutcome::TimedOut(timeout);
            }
            Ok(Ok(crate::cli_process::BoundedLine::Eof)) => break,
            Ok(Ok(crate::cli_process::BoundedLine::TooLong(_))) => continue,
            Ok(Ok(crate::cli_process::BoundedLine::Line(line))) => {
                let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                if val.get("id").and_then(Value::as_u64) == Some(1) {
                    if let Some(err) = val.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Codex initialization failed");
                        child.terminate_tree().await;
                        return ModelProbeOutcome::Failed(truncate_utf8_chars(
                            &sanitize_diagnostic_text(msg),
                            120,
                        ));
                    }
                    initialized = true;
                    break;
                }
            }
            Ok(Err(err)) => {
                child.terminate_tree().await;
                return ModelProbeOutcome::Failed(truncate_utf8_chars(
                    &sanitize_diagnostic_text(&format!("Codex model probe read error: {err}")),
                    120,
                ));
            }
        }
    }
    if !initialized {
        child.terminate_tree().await;
        return ModelProbeOutcome::Failed("Codex did not respond to initialize".to_owned());
    }

    let req_frame = format!(
        "{}\n{}\n",
        serde_json::json!({ "method": "initialized", "params": {} }),
        serde_json::json!({ "id": 2, "method": "model/list", "params": {} })
    );
    if tokio::io::AsyncWriteExt::write_all(&mut stdin, req_frame.as_bytes())
        .await
        .is_err()
        || tokio::io::AsyncWriteExt::flush(&mut stdin).await.is_err()
    {
        child.terminate_tree().await;
        return ModelProbeOutcome::Failed("Failed to request Codex model list".to_owned());
    }

    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(
            remaining,
            crate::cli_process::read_bounded_line(&mut reader, &mut buf, MAX_DISCOVERY_PROBE_BYTES),
        )
        .await
        {
            Err(_) => {
                child.terminate_tree().await;
                return ModelProbeOutcome::TimedOut(timeout);
            }
            Ok(Ok(crate::cli_process::BoundedLine::Eof)) => break,
            Ok(Ok(crate::cli_process::BoundedLine::TooLong(_))) => continue,
            Ok(Ok(crate::cli_process::BoundedLine::Line(line))) => {
                let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                if val.get("id").and_then(Value::as_u64) == Some(2) {
                    child.terminate_tree().await;
                    if let Some(err) = val.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Codex model/list failed");
                        return ModelProbeOutcome::Failed(truncate_utf8_chars(
                            &sanitize_diagnostic_text(msg),
                            120,
                        ));
                    }
                    let parsed = parse_codex_models_response(&val);
                    return if parsed.is_empty() {
                        ModelProbeOutcome::Failed("No Codex models returned".to_owned())
                    } else {
                        ModelProbeOutcome::Loaded(parsed)
                    };
                }
            }
            Ok(Err(err)) => {
                child.terminate_tree().await;
                return ModelProbeOutcome::Failed(truncate_utf8_chars(
                    &sanitize_diagnostic_text(&format!("Codex model read error: {err}")),
                    120,
                ));
            }
        }
    }
    child.terminate_tree().await;
    ModelProbeOutcome::TimedOut(timeout)
}

/// Run a bounded, token-free live model list query for `plane_id` when supported.
pub async fn probe_plane_models(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Option<Vec<PlaneModelOptionDto>> {
    match probe_plane_models_detailed(plane_id, exe, extra_env, timeout).await {
        ModelProbeOutcome::Loaded(models) => Some(models),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_agy_models_output_handles_gemini_4_claude_5_5_and_orchestrator() {
        let raw = "\
\x1b[1mMODEL ID                      DISPLAY NAME                 TIER\x1b[0m
------------------------------------------------------------------
* gemini-4-hydrogen-low         Gemini 4 Hydrogen (Low)      Fast
  gemini-4-hydrogen-medium      Gemini 4 Hydrogen (Medium)   Balanced
  gemini-4-hydrogen-high        Gemini 4 Hydrogen (High)     Deep
  gemini-4-hydrogen-xhigh       Gemini 4 Hydrogen (XHigh)    Max
  gemini-4-neon-high
  gemini-4-carbon-medium
  gemini-pro-orchestrator       Gemini Pro Orchestrator
  claude-sonnet-5-5-high        Claude Sonnet 5.5
  claude-opus-5-5-xhigh         Claude Opus 5.5
";
        let models = parse_agy_models_output(raw);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "gemini-4-hydrogen-low",
                "gemini-4-hydrogen-medium",
                "gemini-4-hydrogen-high",
                "gemini-4-hydrogen-xhigh",
                "gemini-4-neon-high",
                "gemini-4-carbon-medium",
                "gemini-pro-orchestrator",
                "claude-sonnet-5-5-high",
                "claude-opus-5-5-xhigh",
            ]
        );
        let h_xhigh = models
            .iter()
            .find(|m| m.id == "gemini-4-hydrogen-xhigh")
            .unwrap();
        assert_eq!(h_xhigh.base_id.as_deref(), Some("gemini-4-hydrogen"));
        assert_eq!(h_xhigh.effort.as_deref(), Some("xhigh"));

        let orch = models
            .iter()
            .find(|m| m.id == "gemini-pro-orchestrator")
            .unwrap();
        assert_eq!(orch.base_id, None);
        assert_eq!(orch.effort, None);
        assert_eq!(orch.display_name, "Gemini Pro Orchestrator");

        let opus = models
            .iter()
            .find(|m| m.id == "claude-opus-5-5-xhigh")
            .unwrap();
        assert_eq!(opus.base_id.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(opus.effort.as_deref(), Some("xhigh"));
    }

    #[test]
    fn parse_agy_models_output_handles_json_and_deduplicates() {
        let json = r#"{
            "models": [
                {"modelId": "gemini-4-hydrogen-high", "name": "Gemini 4 Hydrogen"},
                {"modelId": "gemini-4-hydrogen-high", "name": "Duplicate"},
                {"modelId": "claude-sonnet-5-5-medium", "name": "Claude Sonnet 5.5"}
            ]
        }"#;
        let models = parse_agy_models_output(json);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gemini-4-hydrogen-high");
        assert_eq!(models[1].id, "claude-sonnet-5-5-medium");
        assert_eq!(models[1].base_id.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(models[1].effort.as_deref(), Some("medium"));
    }

    #[test]
    fn auth_probe_classifiers_never_mark_non_zero_as_authenticated() {
        assert_eq!(
            classify_agy_auth_probe(Some(0), false),
            PlaneAuthState::Authenticated
        );
        assert_eq!(
            classify_agy_auth_probe(Some(1), false),
            PlaneAuthState::AuthRequired
        );
        assert_eq!(
            classify_agy_auth_probe(Some(2), false),
            PlaneAuthState::AuthRequired
        );
        assert_eq!(classify_agy_auth_probe(None, true), PlaneAuthState::Unknown);
        assert_eq!(
            classify_agy_auth_probe(None, false),
            PlaneAuthState::Unknown
        );

        assert_eq!(
            classify_claude_auth_probe(Some(0), false, r#"{"loggedIn":true}"#, ""),
            PlaneAuthState::Authenticated
        );
        assert_eq!(
            classify_claude_auth_probe(Some(0), false, r#"{"loggedIn":false}"#, ""),
            PlaneAuthState::AuthRequired
        );
        assert_eq!(
            classify_claude_auth_probe(Some(1), false, "", "Not logged in"),
            PlaneAuthState::AuthRequired
        );

        assert_eq!(
            classify_codex_auth_probe(Some(0), false, "Logged in using ChatGPT", ""),
            PlaneAuthState::Authenticated
        );
        assert_eq!(
            classify_codex_auth_probe(Some(1), false, "", "Not logged in"),
            PlaneAuthState::AuthRequired
        );
    }

    #[test]
    fn parse_agy_models_output_handles_captured_live_tab_separated_models() {
        let raw = "Fetching available models...\n\
gemini-helium-high\tGemini Helium (High)\n\
gemini-helium-xhigh\tGemini Helium (XHigh)\n\
gemini-helium-medium\tGemini Helium (Medium)\n\
gemini-helium-low\tGemini Helium (Low)\n\
gemini-4-hydrogen-high\tGemini Hydrogen (High)\n\
gemini-4-hydrogen-xhigh\tGemini Hydrogen (XHigh)\n\
gemini-4-hydrogen-medium\tGemini Hydrogen (Medium)\n\
gemini-4-hydrogen-low\tGemini Hydrogen (Low)\n";
        let models = parse_agy_models_output(raw);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "gemini-helium-high",
                "gemini-helium-xhigh",
                "gemini-helium-medium",
                "gemini-helium-low",
                "gemini-4-hydrogen-high",
                "gemini-4-hydrogen-xhigh",
                "gemini-4-hydrogen-medium",
                "gemini-4-hydrogen-low",
            ]
        );
        assert_eq!(models[0].base_id.as_deref(), Some("gemini-helium"));
        assert_eq!(models[0].effort.as_deref(), Some("high"));
        assert_eq!(models[0].display_name, "Gemini Helium (High)");
        assert_eq!(models[4].base_id.as_deref(), Some("gemini-4-hydrogen"));
        assert_eq!(models[4].effort.as_deref(), Some("high"));
        assert_eq!(models[4].display_name, "Gemini Hydrogen (High)");
    }

    #[test]
    fn discovery_timeouts_are_split_for_auth_and_live_models() {
        assert_eq!(AUTH_PROBE_TIMEOUT, Duration::from_secs(5));
        assert_eq!(MODEL_DISCOVERY_TIMEOUT, Duration::from_secs(20));
        assert!(MODEL_DISCOVERY_TIMEOUT > AUTH_PROBE_TIMEOUT);
    }

    #[test]
    fn account_label_extraction_is_accurate_and_never_leaks_secrets() {
        // Real captured `agy login --status` format.
        assert_eq!(
            extract_agy_account_label("Signed in as alice@example.com (Google OAuth).\n", ""),
            Some("alice@example.com (Google OAuth)".to_owned())
        );
        assert_eq!(
            extract_agy_account_label("", "Error: not signed in; run 'agy.exe login' to sign in"),
            None
        );

        // Real captured `claude auth status` JSON without email/org.
        let claude_real = r#"{
            "loggedIn": true,
            "authMethod": "oauth_token",
            "apiProvider": "firstParty",
            "apiKeySource": "ANTHROPIC_API_KEY"
        }"#;
        assert_eq!(
            extract_claude_account_label(claude_real, ""),
            Some("OAuth".to_owned())
        );
        // JSON with email + org + subscriptionType.
        let claude_rich = r#"{
            "loggedIn": true,
            "email": "bob@acme.io",
            "orgName": "Acme",
            "subscriptionType": "max"
        }"#;
        assert_eq!(
            extract_claude_account_label(claude_rich, ""),
            Some("bob@acme.io · Acme · max".to_owned())
        );
        assert_eq!(
            extract_claude_account_label(r#"{"loggedIn":false,"email":"bob@acme.io"}"#, ""),
            None
        );

        // Simulated `codex login status` with masked API key — NEVER echo the key fragment!
        let codex_key = "API key configured - sk-test-***redacted\nAuthentication is checked when you send a request.";
        let codex_label = extract_codex_account_label(codex_key, "").expect("codex label");
        assert_eq!(codex_label, "API key configured");
        assert!(!codex_label.contains("sk-"));
        assert!(!codex_label.contains("redacted"));
        assert_eq!(
            extract_codex_account_label("Logged in using ChatGPT", ""),
            Some("ChatGPT".to_owned())
        );
        assert_eq!(
            extract_codex_account_label("Logged in using ChatGPT (dev@example.com)", ""),
            Some("dev@example.com (ChatGPT)".to_owned())
        );

        // Secret tokens are always rejected by sanitize_account_label.
        assert_eq!(sanitize_account_label("sk-1234567890abcdef"), None);
        assert_eq!(sanitize_account_label("Bearer secret_token"), None);
        assert_eq!(sanitize_account_label("ya29.a0AfH6SM"), None);
        assert_eq!(sanitize_account_label("eyJhbGciOiJIUzI1NiJ9"), None);
    }

    #[test]
    fn antigravity_isolated_profile_helper_sets_required_env_and_args() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = antigravity_profile_paths(tmp.path());
        assert!(paths
            .gemini_home
            .ends_with(Path::new("profiles").join("antigravity").join("gemini")));
        assert!(paths
            .app_data_dir
            .ends_with(Path::new("profiles").join("antigravity").join("app-data")));
        assert!(paths
            .usage_home
            .ends_with(Path::new("profiles").join("antigravity").join("usage-home")));
        ensure_antigravity_profile_dirs(&paths).expect("create isolated profile dirs");
        assert!(paths.gemini_home.is_dir());
        assert!(paths.app_data_dir.is_dir());
        assert!(paths.usage_home.is_dir());

        let env = antigravity_isolated_env(&paths);
        assert!(env.contains(&(
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(
            AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(AGY_ACP_FORCE_FILE_STORAGE_ENV.to_owned(), "1".to_owned())));
        assert!(env.contains(&(
            GEMINI_HOME_ENV.to_owned(),
            skarn_fs::display_path(&paths.gemini_home)
        )));

        let usage_env = antigravity_usage_home_env(&paths);
        let usage_home_str = skarn_fs::display_path(&paths.usage_home);
        assert!(usage_env.contains(&(
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(usage_env.contains(&(
            AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(usage_env.contains(&(
            AGY_CLI_DISABLE_AUTO_UPDATE_ENV.to_owned(),
            "true".to_owned()
        )));
        assert!(usage_env.contains(&(HOME_ENV.to_owned(), usage_home_str.clone())));
        assert!(usage_env.contains(&(USERPROFILE_ENV.to_owned(), usage_home_str)));

        let args = antigravity_acp_profile_args(&paths);
        assert_eq!(args[0], "--gemini-dir");
        assert_eq!(args[1], skarn_fs::display_path(&paths.root));
        assert_eq!(args[2], "--app-data-dir");
        assert_eq!(args[3], AGY_ACP_APP_DATA_SUBDIR);
        assert_eq!(paths.root.join(&args[3]), paths.app_data_dir);
    }

    #[test]
    fn antigravity_profile_paths_strip_windows_verbatim_prefix() {
        let input = Path::new(r"\\?\C:\Users\dev\AppData\Roaming\skarn");
        let paths = antigravity_profile_paths(input);
        assert!(!paths.root.to_string_lossy().starts_with(r"\\?\"));
        assert!(!paths.gemini_home.to_string_lossy().starts_with(r"\\?\"));
        assert!(!paths.app_data_dir.to_string_lossy().starts_with(r"\\?\"));
        assert!(!paths.usage_home.to_string_lossy().starts_with(r"\\?\"));
        let args = antigravity_acp_profile_args(&paths);
        assert!(!args[1].starts_with(r"\\?\"));
        assert_eq!(args[3], AGY_ACP_APP_DATA_SUBDIR);
    }

    #[test]
    fn sync_antigravity_usage_home_copies_on_change_and_cleans_up() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = antigravity_profile_paths(tmp.path());
        ensure_antigravity_profile_dirs(&paths).unwrap();

        let source = antigravity_source_token_path(&paths);
        let target = antigravity_usage_home_token_path(&paths);
        let stamp = antigravity_usage_home_stamp_path(&paths);

        // Pre-seed stale usage-home token + stamp while source is absent.
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"stale-opaque-bytes").unwrap();
        std::fs::write(&stamp, "12:34\n").unwrap();
        assert!(!sync_antigravity_usage_home(&paths, false).unwrap());
        assert!(!target.exists());
        assert!(!stamp.exists());

        // Write source v1 -> copies bytes and records metadata stamp.
        std::fs::write(&source, b"opaque-fixture-v1").unwrap();
        assert!(sync_antigravity_usage_home(&paths, false).unwrap());
        assert_eq!(std::fs::read(&target).unwrap(), b"opaque-fixture-v1");
        assert!(stamp.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            let dir_mode = std::fs::metadata(&paths.usage_home)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600);
            assert_eq!(dir_mode, 0o700);
        }

        // Unchanged source skips overwrite (sentinel remains untouched).
        std::fs::write(&target, b"skip-overwrite-sentinel").unwrap();
        assert!(sync_antigravity_usage_home(&paths, false).unwrap());
        assert_eq!(std::fs::read(&target).unwrap(), b"skip-overwrite-sentinel");

        // force_resync=true overwrites even when source fingerprint matches.
        assert!(sync_antigravity_usage_home(&paths, true).unwrap());
        assert_eq!(std::fs::read(&target).unwrap(), b"opaque-fixture-v1");

        // Changed source length triggers re-copy without force_resync.
        std::fs::write(&target, b"stale-before-v2").unwrap();
        std::fs::write(&source, b"opaque-fixture-v2-changed-len").unwrap();
        assert!(sync_antigravity_usage_home(&paths, false).unwrap());
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"opaque-fixture-v2-changed-len"
        );

        // Missing target triggers re-copy even when stamp still exists.
        std::fs::remove_file(&target).unwrap();
        assert!(sync_antigravity_usage_home(&paths, false).unwrap());
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"opaque-fixture-v2-changed-len"
        );

        // Removing source removes stale target and stamp and returns Ok(false).
        std::fs::remove_file(&source).unwrap();
        assert!(!sync_antigravity_usage_home(&paths, false).unwrap());
        assert!(!target.exists());
        assert!(!stamp.exists());

        // clear_antigravity_usage_home removes usage_home and is idempotent.
        clear_antigravity_usage_home(&paths).unwrap();
        assert!(!paths.usage_home.exists());
        clear_antigravity_usage_home(&paths).unwrap();
    }

    #[test]
    fn extract_acp_account_label_uses_tier_name_and_strips_secrets() {
        let val = serde_json::json!({
            "_meta": {
                "antigravity": {
                    "tier": {
                        "name": "Example Pro Plan"
                    }
                }
            }
        });
        assert_eq!(
            extract_acp_account_label(&val),
            Some("Example Pro Plan".to_owned())
        );
        let leaky = serde_json::json!({
            "_meta": {
                "antigravity": {
                    "tier": {
                        "name": "Bearer secret_token"
                    }
                }
            }
        });
        assert_eq!(
            extract_acp_account_label(&leaky),
            Some("Google OAuth (isolated)".to_owned())
        );
        assert_eq!(
            extract_acp_account_label(&serde_json::json!({})),
            Some("Google OAuth (isolated)".to_owned())
        );
    }

    #[test]
    fn truncate_utf8_chars_handles_multibyte_text_without_panicking() {
        let s = "héllo 🌍世界 — error";
        let cut = truncate_utf8_chars(s, 8);
        assert!(cut.chars().count() <= 8);
        assert!(cut.ends_with('…'));
        assert_eq!(truncate_utf8_chars("ok", 10), "ok");
        assert_eq!(truncate_utf8_chars("ok", 0), "");
    }

    #[test]
    fn evergreen_aliases_contain_zero_legacy_versions() {
        let claude = evergreen_plane_model_aliases(&PlaneId::claude_agent_cli());
        assert_eq!(claude.len(), 5);
        for m in claude {
            assert!(!m.id.contains("4-6"));
            assert!(!m.id.contains("4-5"));
            assert_eq!(
                m.supported_efforts,
                vec!["low", "medium", "high", "xhigh", "max"]
            );
            assert_eq!(m.default_effort.as_deref(), Some("medium"));
        }
        assert!(evergreen_plane_model_aliases(&PlaneId::antigravity_acp()).is_empty());
        assert!(evergreen_plane_model_aliases(&PlaneId::gemini_cli_acp()).is_empty());
    }

    #[test]
    fn parse_codex_models_response_supports_data_and_models_shapes() {
        let val = serde_json::json!({
            "id": 2,
            "result": {
                "data": [
                    {
                        "id": "gpt-6.3-astra",
                        "displayName": "GPT-6.3-Astra",
                        "description": "Default",
                        "supportedReasoningEfforts": [
                            { "reasoningEffort": "low", "description": "Fast" },
                            { "reasoningEffort": "medium", "description": "Balanced" },
                            { "reasoningEffort": "high", "description": "Deep" },
                            { "reasoningEffort": "xhigh", "description": "Extra" },
                            { "reasoningEffort": "max", "description": "Max" },
                            { "reasoningEffort": "ultra", "description": "Delegated" },
                            { "reasoningEffort": "persistent", "description": "Long" },
                            { "reasoningEffort": "low", "description": "Duplicate" },
                            { "reasoningEffort": "--bad-flag", "description": "Rejected" }
                        ],
                        "defaultReasoningEffort": "low"
                    },
                    {
                        "id": "o3-mini-high",
                        "name": "o3 Mini High",
                        "supportedReasoningEfforts": ["low", "medium", "high"],
                        "defaultReasoningEffort": "ultra"
                    },
                    { "id": "hidden-model", "hidden": true }
                ]
            }
        });
        let parsed = parse_codex_models_response(&val);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "gpt-6.3-astra");
        assert_eq!(parsed[0].display_name, "GPT-6.3-Astra");
        assert_eq!(
            parsed[0].supported_efforts,
            vec![
                "low",
                "medium",
                "high",
                "xhigh",
                "max",
                "ultra",
                "persistent"
            ]
        );
        assert_eq!(parsed[0].default_effort.as_deref(), Some("low"));
        assert_eq!(parsed[1].id, "o3-mini-high");
        assert_eq!(parsed[1].base_id.as_deref(), Some("o3-mini"));
        assert_eq!(parsed[1].effort.as_deref(), Some("high"));
        assert_eq!(parsed[1].supported_efforts, vec!["low", "medium", "high"]);
        assert_eq!(
            parsed[1].default_effort, None,
            "defaultReasoningEffort outside supportedReasoningEfforts must be dropped"
        );

        let alt = serde_json::json!({
            "result": {
                "models": [
                    { "model": "codex-mini", "display_name": "Codex Mini" }
                ]
            }
        });
        let parsed_alt = parse_codex_models_response(&alt);
        assert_eq!(parsed_alt.len(), 1);
        assert_eq!(parsed_alt[0].id, "codex-mini");
        assert_eq!(parsed_alt[0].display_name, "Codex Mini");
        assert!(parsed_alt[0].supported_efforts.is_empty());
        assert_eq!(parsed_alt[0].default_effort, None);
    }

    #[test]
    fn probe_and_login_diagnostics_redact_emails_tokens_and_code() {
        let dirty = "auth failed for alice@example.com with Bearer secret_tok_98765 and code=abc_secret_code\nsecond line";
        let clean = sanitize_login_diagnostic(dirty, Some("abc_secret_code"));
        assert!(!clean.contains("alice@example.com"));
        assert!(!clean.contains("secret_tok_98765"));
        assert!(!clean.contains("abc_secret_code"));
        assert!(clean.contains("<email>"));
        assert!(clean.contains("***"));
        assert!(!clean.contains("second line"));

        // Preserve URL userinfo redaction without mangling `https://***@host`.
        let url_dirty = "connect https://bob:pass@example.com/api failed (bob@example.org).";
        let url_clean = sanitize_probe_diagnostic(url_dirty);
        assert!(!url_clean.contains("pass"));
        assert!(!url_clean.contains("bob@example.org"));
        assert!(url_clean.contains("https://***@example.com/api"));
        assert!(url_clean.contains("<email>"));
    }

    #[cfg(unix)]
    fn write_unix_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write unix test script");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod unix test script");
        path
    }

    #[cfg(windows)]
    fn write_windows_ps_shim(dir: &Path, name: &str, ps_body: &str) -> PathBuf {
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

    #[test]
    fn probe_antigravity_acp_pipes_stdin_and_parses_authenticated_models() {
        let tmp = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        let exe = write_unix_script(
            tmp.path(),
            "fake-agy-ok",
            r#"#!/bin/sh
IFS= read -r _init || exit 2
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r _new || exit 3
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"},{"modelId":"gemini-helium-low","name":"Gemini Helium (Low)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Tier"}}}}}'
IFS= read -r _close || true
exit 0
"#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim(
            tmp.path(),
            "fake-agy-ok",
            r#"
$null = [Console]::In.ReadLine()
if ($null -eq $_) { }
[Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
[Console]::Out.Flush()
$newLine = [Console]::In.ReadLine()
if ([string]::IsNullOrEmpty($newLine)) { exit 3 }
[Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"},{"modelId":"gemini-helium-low","name":"Gemini Helium (Low)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Tier"}}}}}')
[Console]::Out.Flush()
$null = [Console]::In.ReadLine()
exit 0
"#,
        );

        let profile = antigravity_profile_paths(tmp.path());
        ensure_antigravity_profile_dirs(&profile).unwrap();
        let args = antigravity_acp_profile_args(&profile);
        let env = antigravity_isolated_env(&profile);
        let env_refs: Vec<(&str, &str)> =
            env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();

        let res = crate::async_rt::block_on(probe_antigravity_acp(
            &exe,
            &args,
            &env_refs,
            Duration::from_secs(10),
        ));
        match res {
            AgyAcpProbeResult::Authenticated {
                account_label,
                models,
                slash_commands,
            } => {
                assert_eq!(account_label.as_deref(), Some("Example Pro Tier"));
                assert_eq!(models.len(), 2);
                assert_eq!(models[0].id, "gemini-4-hydrogen-high");
                assert_eq!(models[1].id, "gemini-helium-low");
                assert!(slash_commands.is_empty());
            }
            other => panic!("expected Authenticated, got {other:?}"),
        }
    }

    #[test]
    fn parse_available_commands_update_supports_v1_v2_dedup_and_ignores_custom_types() {
        let payload = serde_json::json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "available_commands_update",
                "availableCommands": [
                    { "name": "/swarm", "description": "Run a swarm" },
                    { "name": "SWARM", "description": "Duplicate case-insensitive" },
                    { "name": "teamwork", "description": "Team run", "type": "command", "input": { "hint": "goal" } },
                    { "name": "boost", "description": "Boost run", "type": "COMMAND" },
                    { "name": "widget", "description": "Skip custom type", "type": "custom_ui_widget" },
                    { "name": "///", "description": "Skip empty after stripping slashes" },
                    { "name": "plan", "description": "Plan mode", "input": { "hint": "   " } }
                ]
            }
        });
        let cmds = parse_available_commands_update(&payload).expect("commands parsed");
        assert_eq!(
            cmds,
            vec![
                PlaneSlashCommand {
                    name: "swarm".to_owned(),
                    description: "Run a swarm".to_owned(),
                    input_hint: None,
                },
                PlaneSlashCommand {
                    name: "teamwork".to_owned(),
                    description: "Team run".to_owned(),
                    input_hint: Some("goal".to_owned()),
                },
                PlaneSlashCommand {
                    name: "boost".to_owned(),
                    description: "Boost run".to_owned(),
                    input_hint: None,
                },
                PlaneSlashCommand {
                    name: "plan".to_owned(),
                    description: "Plan mode".to_owned(),
                    input_hint: None,
                },
            ]
        );

        // Non-command updates return None.
        assert!(parse_available_commands_update(&serde_json::json!({
            "update": { "sessionUpdate": "usage_update", "used": 0, "size": 1048576 }
        }))
        .is_none());

        // Discovery cache retains non-empty commands across empty refresh and clears on auth loss.
        let cache = PlaneDiscoveryCache::new();
        let pid = PlaneId::antigravity_acp();
        cache.replace_with_slash_commands(
            &pid,
            PlaneAuthState::Authenticated,
            Some("Example Pro".to_owned()),
            Vec::new(),
            cmds.clone(),
            None,
        );
        cache.set_slash_commands(&pid, Vec::new());
        assert_eq!(cache.get(&pid).unwrap().slash_commands, cmds);

        // Full snapshot replacement when new non-empty list arrives.
        let replacement = vec![PlaneSlashCommand {
            name: "goal".to_owned(),
            description: "Goal mode".to_owned(),
            input_hint: None,
        }];
        cache.set_slash_commands(&pid, replacement.clone());
        assert_eq!(cache.get(&pid).unwrap().slash_commands, replacement);

        // Empty replace() preserves cached non-empty commands while Authenticated.
        cache.replace(&pid, PlaneAuthState::Authenticated, None, Vec::new(), None);
        assert_eq!(cache.get(&pid).unwrap().slash_commands, replacement);

        // AuthRequired and NotInstalled clear cached slash commands.
        cache.set_auth_state(&pid, PlaneAuthState::AuthRequired);
        assert!(cache.get(&pid).unwrap().slash_commands.is_empty());

        cache.set_slash_commands(&pid, replacement);
        cache.set_auth_state(&pid, PlaneAuthState::NotInstalled);
        assert!(cache.get(&pid).unwrap().slash_commands.is_empty());
    }

    #[test]
    fn probe_antigravity_acp_drains_delayed_available_commands_update() {
        let tmp = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        let exe = write_unix_script(
            tmp.path(),
            "fake-agy-cmds",
            r#"#!/bin/sh
IFS= read -r _init || exit 2
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r _new || exit 3
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Tier"}}}}}'
sleep 0.05
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"usage_update","used":0,"size":1048576}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"swarm","description":"Run a swarm"},{"name":"teamwork","description":"Run teamwork","input":{"hint":"task"}},{"name":"boost","description":"Boost"}]}}}'
IFS= read -r _close || true
exit 0
"#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim(
            tmp.path(),
            "fake-agy-cmds",
            r#"
$null = [Console]::In.ReadLine()
[Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
[Console]::Out.Flush()
$newLine = [Console]::In.ReadLine()
if ([string]::IsNullOrEmpty($newLine)) { exit 3 }
[Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Tier"}}}}}')
[Console]::Out.Flush()
Start-Sleep -Milliseconds 50
[Console]::Out.WriteLine('{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"usage_update","used":0,"size":1048576}}}')
[Console]::Out.WriteLine('{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"swarm","description":"Run a swarm"},{"name":"teamwork","description":"Run teamwork","input":{"hint":"task"}},{"name":"boost","description":"Boost"}]}}}')
[Console]::Out.Flush()
$null = [Console]::In.ReadLine()
exit 0
"#,
        );

        let ws_dir = tempfile::tempdir().expect("ws tempdir");
        let res = crate::async_rt::block_on(probe_antigravity_acp_in_cwd(
            &exe,
            &[],
            &[],
            Some(ws_dir.path()),
            Duration::from_secs(10),
        ));
        match res {
            AgyAcpProbeResult::Authenticated {
                slash_commands,
                models,
                ..
            } => {
                assert_eq!(models.len(), 1);
                let names: Vec<&str> = slash_commands.iter().map(|c| c.name.as_str()).collect();
                assert_eq!(names, vec!["swarm", "teamwork", "boost"]);
                assert_eq!(slash_commands[1].input_hint.as_deref(), Some("task"));
            }
            other => panic!("expected Authenticated, got {other:?}"),
        }
    }

    #[test]
    fn probe_antigravity_acp_captures_sanitized_stderr_on_protocol_unavailable() {
        let tmp = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        let exe = write_unix_script(
            tmp.path(),
            "fake-agy-err",
            r#"#!/bin/sh
echo "boom for user@example.com Bearer secret_token_12345" >&2
exit 1
"#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim(
            tmp.path(),
            "fake-agy-err",
            r#"
[Console]::Error.WriteLine('boom for user@example.com Bearer secret_token_12345')
exit 1
"#,
        );

        let res = crate::async_rt::block_on(probe_antigravity_acp(
            &exe,
            &[],
            &[],
            Duration::from_secs(10),
        ));
        match res {
            AgyAcpProbeResult::ProtocolUnavailable { reason } => {
                let msg = reason.expect("expected sanitized stderr reason");
                assert!(msg.contains("boom"), "got {msg}");
                assert!(msg.contains("<email>"), "got {msg}");
                assert!(!msg.contains("user@example.com"), "got {msg}");
                assert!(!msg.contains("secret_token_12345"), "got {msg}");
            }
            other => panic!("expected ProtocolUnavailable, got {other:?}"),
        }
    }
}
