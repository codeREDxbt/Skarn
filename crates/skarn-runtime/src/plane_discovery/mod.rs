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

mod acp_probe;
mod auth;
mod cache;
mod models;
mod probes;
mod profile;
#[cfg(test)]
mod tests;

use std::time::Duration;

pub use acp_probe::{
    parse_available_commands_update, probe_antigravity_acp, probe_antigravity_acp_in_cwd,
    probe_antigravity_acp_with_session_result, probe_antigravity_acp_with_session_result_in_cwd,
};
pub use auth::{
    classify_agy_auth_probe, classify_claude_auth_probe, classify_codex_auth_probe,
    extract_acp_account_label, extract_acp_tier_name, extract_agy_account_label,
    extract_claude_account_label, extract_codex_account_label, probe_gemini_local_auth_presence,
    probe_gemini_local_auth_presence_with_label, redact_emails, sanitize_account_label,
    sanitize_login_diagnostic, sanitize_probe_diagnostic,
};
pub use cache::{
    AgyAcpProbeResult, AuthProbeResult, CachedDiscovery, DiscoveryChangeListener,
    ModelProbeOutcome, PlaneDiscoveryCache,
};
pub use models::{
    evergreen_plane_model_aliases, humanize_model_slug, parse_acp_available_models,
    parse_agy_models_output, parse_codex_models_response, split_model_effort_slug,
    strip_ansi_codes, CLAUDE_DEFAULT_EFFORT, CLAUDE_SUPPORTED_EFFORTS,
};
pub use probes::{
    probe_plane_auth_state, probe_plane_auth_state_with_label, probe_plane_models,
    probe_plane_models_detailed,
};
pub use profile::{
    antigravity_acp_profile_args, antigravity_isolated_env, antigravity_profile_paths,
    antigravity_source_token_fingerprint, antigravity_source_token_path,
    antigravity_usage_home_env, antigravity_usage_home_stamp_path,
    antigravity_usage_home_token_path, clear_antigravity_usage_home,
    ensure_antigravity_profile_dirs, merge_env_overrides, sync_antigravity_usage_home,
    AntigravityProfilePaths, AGY_ACP_APP_DATA_SUBDIR, AGY_ACP_FORCE_FILE_STORAGE_ENV,
    AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV, AGY_CLI_DISABLE_AUTO_UPDATE_ENV,
    AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV, AGY_OAUTH_TOKEN_FILE, AGY_USAGE_HOME_SUBDIR,
    AGY_USAGE_SOURCE_STAMP_FILE, GEMINI_HOME_ENV, HOME_ENV, USERPROFILE_ENV,
};

/// Maximum stdout/stderr bytes captured from auth/model CLI probes (64 KiB).
pub const MAX_DISCOVERY_PROBE_BYTES: usize = 64 * 1024;

/// Fast wall-clock timeout for lightweight local auth status probes.
pub const AUTH_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Generous wall-clock timeout for live CLI model listing (`agy models` takes ~6–8s cold).
pub const MODEL_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);

/// Legacy alias matching [`AUTH_PROBE_TIMEOUT`].
pub const DISCOVERY_PROBE_TIMEOUT: Duration = AUTH_PROBE_TIMEOUT;

/// Maximum wait after `session/new` response for `available_commands_update`
/// (live `agy.exe 1.6.5` emits it ~62–78ms after `session/new`).
pub const ACP_COMMANDS_DRAIN_TIMEOUT: Duration = Duration::from_millis(600);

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
