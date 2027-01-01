//! Native GPUI auto-updater (`updates.rs`).
//!
//! Security and verification invariants:
//! - Derives the GitHub Releases endpoint strictly from `[workspace.package] repository`
//!   (`CARGO_PKG_REPOSITORY`) via `skarn_ai::updates`.
//! - Strictly blocks ALL outbound network requests when `local_only == true`
//!   (checked before any other guard).
//! - Mandatory fail-closed authenticity gate on ALL platforms: fetches
//!   `SHA256SUMS.txt` + `SHA256SUMS.txt.minisig`, verifies the pre-hashed Ed25519
//!   Minisign signature against [`SKARN_RELEASE_MINISIGN_PUBKEY`] (`allow_legacy = false`),
//!   verifies exact `tag:<target>` and `repo:<slug>` tokens in the signed trusted
//!   comment, and matches the downloaded artifact's streaming SHA-256 against the
//!   verified manifest before renaming from `.part`.
//! - Keeps `verify_authenticode` intact on Windows behind [`REQUIRE_AUTHENTICODE`]
//!   (log-only while SignPath Foundation approval is pending; never bypasses Minisign).
//! - Compares numeric semver triples cleanly (`0.1.0 -> 0.2.0 -> 0.2.1 -> 1.0.0`)
//!   and ignores legacy archived Tauri releases and non-matching repositories.

mod install;
mod platform;
mod release_notes;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub use self::install::{
    atomic_swap_tarball_binary, check_for_update_at, download_and_verify_update_with_key,
    verify_sha256_bytes,
};
pub use self::install::{check_for_update, download_and_verify_update, install_verified_update};
#[cfg(all(windows, test))]
pub use self::install::{update_dir, verify_authenticode};
#[cfg(test)]
pub use self::platform::{
    detect_linux_install_kind_with, select_artifact_for_platform, LinuxInstallKind,
};
pub use self::platform::{InstallOutcome, UpdateError};
pub use self::release_notes::{current_version_highlights, UpdateCheckResult, UpdateStatus};
#[cfg(test)]
pub use self::release_notes::{
    evaluate_release_info, extract_changelog_section, format_release_notes,
    is_legacy_tauri_release, is_newer_gpui_release, parse_semver_triple,
};

/// In-app updater kill-switch mirrored from [`skarn_ai::updates::UPDATES_ENABLED`].
pub const UPDATES_ENABLED: bool = skarn_ai::updates::UPDATES_ENABLED;

/// Pinned Ed25519 Minisign public key mirrored from [`skarn_ai::updates`].
pub const SKARN_RELEASE_MINISIGN_PUBKEY: &str = skarn_ai::updates::SKARN_RELEASE_MINISIGN_PUBKEY;

/// Windows Authenticode hard-rejection gate.
///
/// Remains `false` (log-only) while SignPath Foundation approval is pending;
/// Minisign verification of `SHA256SUMS.txt.minisig` is mandatory regardless.
#[cfg_attr(not(windows), allow(dead_code))]
pub const REQUIRE_AUTHENTICODE: bool = false;

/// Running build version from the workspace manifest.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Canonical repository URL from `[workspace.package] repository`.
pub const REPOSITORY_URL: &str = env!("CARGO_PKG_REPOSITORY");

/// GitHub API endpoint derived from [`REPOSITORY_URL`].
#[cfg(test)]
pub fn latest_release_url() -> String {
    skarn_ai::updates::latest_release_url()
}

/// Canonical user-facing copy when `UPDATES_ENABLED` is `false`.
pub const UPDATES_DISABLED_MESSAGE: &str =
    "In-app updates are currently disabled while release signing is being finalized. Check GitHub Releases for new builds.";

/// Embedded changelog used to show current-version highlights inside Settings -> Updates.
pub const EMBEDDED_CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

/// Maximum characters surfaced in an inline release-notes card.
pub const MAX_RELEASE_NOTES_CHARS: usize = 4_000;

/// Maximum rendered lines surfaced in an inline release-notes card.
pub const MAX_RELEASE_NOTES_LINES: usize = 40;
