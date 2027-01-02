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

mod apply;
mod check;
mod config;
mod discovery_sync;
mod probe;
mod updater;
mod version;

#[cfg(test)]
mod tests;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use skarn_protocol::PlaneId;

#[cfg(test)]
pub(crate) use config::is_npm_managed_gemini_binary;
pub use config::{PlaneCliOverride, PlaneUpdaterConfig};
pub use updater::PlaneUpdater;
pub use version::parse_semver_triple;
#[cfg(test)]
pub(crate) use version::{
    extract_semver_string, is_newer_version, parse_github_release_version,
    parse_npm_registry_version, parse_plain_text_version,
};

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
