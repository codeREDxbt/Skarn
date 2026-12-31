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

use std::fmt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use skarn_ai::updates::{
    download_installer_raw, fetch_bytes_asset_raw, parse_checksum, parse_sha256sums_entry,
    release_slug, verify_sha256sums_signature, ReleaseAsset, ReleaseInfo,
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

/// How the running Linux binary appears to have been installed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinuxInstallKind {
    Tarball,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Deb,
}

/// Pure classifier for Linux install kind so unit tests can cover Debian vs
/// non-Debian (Arch/Fedora/NixOS) hosts without reading host system files.
#[cfg(any(target_os = "linux", test))]
pub fn detect_linux_install_kind_with(
    exe_path: &Path,
    has_dpkg_apt: bool,
    dpkg_owns_exe: bool,
    is_debian_family: bool,
) -> LinuxInstallKind {
    if (exe_path.starts_with("/usr") || exe_path.starts_with("/bin"))
        && has_dpkg_apt
        && (dpkg_owns_exe || is_debian_family)
    {
        LinuxInstallKind::Deb
    } else {
        LinuxInstallKind::Tarball
    }
}

/// Check whether `/etc/os-release` identifies a Debian/Ubuntu family distro.
#[cfg(target_os = "linux")]
fn is_debian_family_os_release() -> bool {
    let Ok(content) = std::fs::read_to_string("/etc/os-release") else {
        return false;
    };
    is_debian_family_text(&content)
}

#[cfg(any(target_os = "linux", test))]
fn is_debian_family_text(os_release: &str) -> bool {
    for line in os_release.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("ID=")
            .or_else(|| trimmed.strip_prefix("ID_LIKE="))
        {
            let value = rest.trim_matches('"').to_ascii_lowercase();
            if value
                .split_whitespace()
                .any(|tok| matches!(tok, "debian" | "ubuntu" | "linuxmint" | "pop"))
            {
                return true;
            }
        }
    }
    false
}

/// Detect whether a Linux executable path belongs to a system `.deb` install
/// (`/usr/...` or `/bin/...` on a dpkg/apt host) or a portable `.tar.gz` install.
pub fn detect_linux_install_kind(exe_path: &Path) -> LinuxInstallKind {
    #[cfg(target_os = "linux")]
    {
        let system_path = exe_path.starts_with("/usr") || exe_path.starts_with("/bin");
        let has_dpkg_apt = system_path
            && find_executable_in_path("dpkg").is_some()
            && find_executable_in_path("apt-get").is_some();
        let dpkg_owns_exe = if has_dpkg_apt {
            std::process::Command::new("dpkg")
                .arg("-S")
                .arg(exe_path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        } else {
            false
        };
        let is_debian_family = has_dpkg_apt && is_debian_family_os_release();
        detect_linux_install_kind_with(exe_path, has_dpkg_apt, dpkg_owns_exe, is_debian_family)
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Off Linux (tests on Windows/macOS), avoid claiming Debian ownership
        // unless tests explicitly invoke `detect_linux_install_kind_with`.
        let _ = exe_path;
        LinuxInstallKind::Tarball
    }
}

/// Select the platform-appropriate release artifact from [`ReleaseInfo`].
pub fn select_artifact_for_platform(
    info: &ReleaseInfo,
    target_os: &str,
    linux_kind: LinuxInstallKind,
) -> Option<ReleaseAsset> {
    match target_os {
        "windows" => info.installer.clone(),
        "linux" => match linux_kind {
            LinuxInstallKind::Tarball => info.linux_tarball.clone(),
            LinuxInstallKind::Deb => info.linux_deb.clone(),
        },
        _ => None,
    }
}

fn current_linux_install_kind() -> LinuxInstallKind {
    static CACHED: std::sync::OnceLock<LinuxInstallKind> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| {
        std::env::current_exe()
            .map(|p| detect_linux_install_kind(&p))
            .unwrap_or(LinuxInstallKind::Tarball)
    })
}

/// Outcome of applying a Minisign-verified update package.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub enum InstallOutcome {
    /// Installer was spawned (Windows); app should exit so it can complete and reopen.
    ExitToComplete,
    /// Binary was atomically swapped (or privileged installer started); user should restart.
    RestartRequired,
    /// Automatic elevation/swap was unavailable; surface verified path and copyable command.
    ManualInstall { path: PathBuf, command: String },
}

/// Typed updater error preserving stable error codes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateError {
    /// Blocked by workspace `local_only` privacy mode (zero network calls).
    LocalOnly,
    /// Blocked by the compile-time `UPDATES_ENABLED` kill-switch (zero network calls).
    Disabled(String),
    /// Network, verification, or signature failure.
    Failed(String),
    /// Installer was verified, but the OS blocked launching it (e.g. Smart App Control).
    #[cfg_attr(not(windows), allow(dead_code))]
    LaunchBlocked {
        message: String,
        release_url: String,
    },
}

impl UpdateError {
    #[cfg(test)]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::LocalOnly => "local_only_blocked",
            Self::Disabled(_) => "updates_disabled",
            Self::Failed(_) => "update_failed",
            Self::LaunchBlocked { .. } => "launch_blocked",
        }
    }

    #[cfg(test)]
    pub const fn retryable(&self) -> bool {
        matches!(self, Self::Failed(_) | Self::LaunchBlocked { .. })
    }

    pub fn message(&self) -> &str {
        match self {
            Self::LocalOnly => {
                "Update checks are blocked while Local-only privacy mode is enabled."
            }
            Self::Disabled(msg) | Self::Failed(msg) | Self::LaunchBlocked { message: msg, .. } => {
                msg.as_str()
            }
        }
    }
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

/// Canonical user-facing copy when `UPDATES_ENABLED` is `false`.
pub const UPDATES_DISABLED_MESSAGE: &str =
    "In-app updates are currently disabled while release signing is being finalized. Check GitHub Releases for new builds.";

fn updates_disabled_error() -> UpdateError {
    UpdateError::Disabled(UPDATES_DISABLED_MESSAGE.into())
}

/// Embedded changelog used to show current-version highlights inside Settings -> Updates.
pub const EMBEDDED_CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

/// Maximum characters surfaced in an inline release-notes card.
pub const MAX_RELEASE_NOTES_CHARS: usize = 4_000;

/// Maximum rendered lines surfaced in an inline release-notes card.
pub const MAX_RELEASE_NOTES_LINES: usize = 40;

fn strip_inline_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(']') else {
            out.push('[');
            rest = after_open;
            continue;
        };
        let label = &after_open[..close];
        let after_close = &after_open[close + 1..];
        if let Some(after_paren) = after_close.strip_prefix('(') {
            if let Some(end_paren) = after_paren.find(')') {
                out.push_str(label);
                rest = &after_paren[end_paren + 1..];
                continue;
            }
        }
        out.push('[');
        out.push_str(label);
        out.push(']');
        rest = after_close;
    }
    out.push_str(rest);
    out
}

/// Normalize GitHub release notes or changelog markdown into compact, bounded
/// plaintext lines suitable for Settings -> Updates. Returns `None` when empty.
pub fn format_release_notes(raw: Option<&str>) -> Option<String> {
    let text = raw?;
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    let mut prev_blank = true;
    let mut total_chars = 0usize;
    let mut truncated = false;

    for raw_line in normalized.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !prev_blank && !lines.is_empty() {
                lines.push(String::new());
                prev_blank = true;
            }
            continue;
        }
        prev_blank = false;

        let cleaned = if let Some(rest) = trimmed.strip_prefix('#') {
            rest.trim_start_matches('#').trim().to_string()
        } else if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            format!("• {}", rest.trim())
        } else {
            trimmed.to_string()
        };

        let plain = strip_inline_markdown_links(&cleaned)
            .replace("**", "")
            .replace('`', "");
        let plain = plain.trim().to_string();
        if plain.is_empty() {
            continue;
        }
        if lines.len() >= MAX_RELEASE_NOTES_LINES
            || total_chars + plain.len() + 1 > MAX_RELEASE_NOTES_CHARS
        {
            truncated = true;
            break;
        }
        total_chars += plain.len() + 1;
        lines.push(plain);
    }

    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        return None;
    }
    let mut result = lines.join("\n");
    if truncated {
        result.push_str("\n…");
    }
    Some(result)
}

/// Extract the `## [<version>]` section from Keep-a-Changelog formatted markdown.
pub fn extract_changelog_section(changelog_md: &str, version: &str) -> Option<String> {
    let ver = version.trim().strip_prefix('v').unwrap_or(version.trim());
    let prefix_exact = format!("## [{ver}]");
    let mut collecting = false;
    let mut collected = Vec::new();
    for line in changelog_md.lines() {
        let trimmed = line.trim();
        if !collecting {
            if trimmed == prefix_exact
                || trimmed.starts_with(&format!("{prefix_exact} "))
                || trimmed.starts_with(&format!("{prefix_exact}-"))
            {
                collecting = true;
            }
            continue;
        }
        if trimmed.starts_with("## [") {
            break;
        }
        collected.push(line);
    }
    if !collecting {
        return None;
    }
    format_release_notes(Some(&collected.join("\n")))
}

/// Formatted highlights for the running version embedded at compile time.
pub fn current_version_highlights() -> String {
    extract_changelog_section(EMBEDDED_CHANGELOG, CURRENT_VERSION)
        .unwrap_or_else(|| "See GitHub Releases for the full changelog.".to_string())
}

/// Result of checking the release feed against [`CURRENT_VERSION`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_tag: String,
    pub newer: bool,
    pub release_url: String,
    /// True only when the OS artifact, `SHA256SUMS.txt`, and `SHA256SUMS.txt.minisig` are all present.
    pub installer_available: bool,
    /// The platform-matched artifact (`Skarn-Setup-<ver>.exe`, `.tar.gz`, or `.deb`).
    pub installer: Option<ReleaseAsset>,
    /// Optional legacy `.exe.sha256` sidecar (informational only; never trusted alone).
    pub checksum: Option<ReleaseAsset>,
    /// Unified `SHA256SUMS.txt` manifest (mandatory for verification).
    pub checksums_manifest: Option<ReleaseAsset>,
    /// Detached Ed25519 Minisign signature `SHA256SUMS.txt.minisig` (mandatory).
    pub checksums_signature: Option<ReleaseAsset>,
    /// Bounded plaintext/bullet summary from GitHub release `body`, when present.
    pub release_notes: Option<String>,
}

/// UI state machine surfaced in Settings -> Updates.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate {
        checked_version: String,
    },
    UpdateAvailable(UpdateCheckResult),
    Downloading {
        downloaded: u64,
        total: u64,
    },
    Installing,
    RestartRequired {
        tag: String,
    },
    ManualInstall {
        path: PathBuf,
        command: String,
        release_url: String,
    },
    BlockedLocalOnly,
    Disabled(String),
    Failed(String),
    FailedWithReleaseUrl {
        message: String,
        release_url: String,
    },
}

/// Parse a numeric semver triple (`v0.1.0` or `0.1.0`). Rejects pre-release/legacy suffixes.
pub fn parse_semver_triple(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim();
    let core = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Normalize a repository URL for prefix comparison.
fn normalize_url_prefix(url: &str) -> String {
    url.trim()
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or(url.trim().trim_end_matches('/'))
        .to_ascii_lowercase()
}

fn is_canonical_asset_name_for_tag(tag_lower: &str, name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let expected_ver = tag_lower.strip_prefix('v').unwrap_or(tag_lower);
    lower == format!("skarn-setup-{expected_ver}.exe")
        || lower == format!("skarn-{expected_ver}-x86_64-linux.tar.gz")
        || lower == format!("skarn_{expected_ver}_amd64.deb")
}

/// Returns `true` when a release is a legacy archived Tauri release or comes from
/// an untrusted / mismatched repository.
pub fn is_legacy_tauri_release(tag: &str, html_url: &str, installer_name: Option<&str>) -> bool {
    let repo_prefix = normalize_url_prefix(REPOSITORY_URL);
    let html_norm = html_url.trim().to_ascii_lowercase();
    if !html_norm.starts_with(&format!("{repo_prefix}/")) && html_norm != repo_prefix {
        return true;
    }

    let tag_lower = tag.trim().to_ascii_lowercase();
    if tag_lower.starts_with("tauri-")
        || tag_lower.starts_with("legacy-")
        || tag_lower.ends_with("-tauri")
        || tag_lower.ends_with("-legacy")
        || tag_lower.contains("tauri")
    {
        return true;
    }

    if let Some(name) = installer_name {
        if !is_canonical_asset_name_for_tag(&tag_lower, name) {
            return true;
        }
    }

    false
}

/// Evaluate whether `latest` is a strictly newer, non-legacy release.
pub fn is_newer_gpui_release(
    current: &str,
    tag: &str,
    html_url: &str,
    installer_name: Option<&str>,
) -> bool {
    if is_legacy_tauri_release(tag, html_url, installer_name) {
        return false;
    }
    match (parse_semver_triple(tag), parse_semver_triple(current)) {
        (Some(latest), Some(curr)) => latest > curr,
        _ => false,
    }
}

/// Convert a raw [`ReleaseInfo`] into a filtered [`UpdateCheckResult`].
pub fn evaluate_release_info(current: &str, info: ReleaseInfo) -> UpdateCheckResult {
    let linux_kind = current_linux_install_kind();
    let artifact = select_artifact_for_platform(&info, std::env::consts::OS, linux_kind);
    let artifact_name = artifact.as_ref().map(|a| a.name.as_str());
    let legacy = is_legacy_tauri_release(&info.tag, &info.html_url, artifact_name);
    let newer = !legacy && is_newer_gpui_release(current, &info.tag, &info.html_url, artifact_name);
    let installer = if legacy { None } else { artifact };
    let checksum = if legacy { None } else { info.checksum };
    let checksums_manifest = if legacy {
        None
    } else {
        info.checksums_manifest
    };
    let checksums_signature = if legacy {
        None
    } else {
        info.checksums_signature
    };
    let installer_available =
        installer.is_some() && checksums_manifest.is_some() && checksums_signature.is_some();

    UpdateCheckResult {
        current_version: current.to_string(),
        latest_tag: info.tag,
        newer,
        release_url: info.html_url,
        installer_available,
        installer,
        checksum,
        checksums_manifest,
        checksums_signature,
        release_notes: format_release_notes(info.body.as_deref()),
    }
}

/// Per-user staging directory for downloaded installers:
/// `%LOCALAPPDATA%\Skarn\updates` on Windows, or
/// `$XDG_CACHE_HOME/skarn/updates` / `$HOME/.cache/skarn/updates` elsewhere.
pub fn update_dir() -> PathBuf {
    #[cfg(windows)]
    {
        match std::env::var_os("LOCALAPPDATA") {
            Some(root) => PathBuf::from(root).join("Skarn").join("updates"),
            None => std::env::temp_dir().join("skarn-updates"),
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("skarn").join("updates");
            }
        }
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            return PathBuf::from(home)
                .join(".cache")
                .join("skarn")
                .join("updates");
        }
        std::env::temp_dir().join("skarn-updates")
    }
}

/// Compute lowercase hex SHA-256 of an in-memory buffer and verify against a published checksum.
pub fn verify_sha256_bytes(
    bytes: &[u8],
    expected_checksum_text: &str,
) -> Result<String, UpdateError> {
    let expected = parse_checksum(expected_checksum_text).ok_or_else(|| {
        UpdateError::Failed("Published checksum is not a valid SHA-256 digest.".into())
    })?;
    let digest = Sha256::digest(bytes);
    let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    if actual.eq_ignore_ascii_case(&expected) {
        Ok(actual)
    } else {
        Err(UpdateError::Failed(format!(
            "SHA-256 mismatch: expected {expected}, got {actual}."
        )))
    }
}

/// Verify an on-disk installer file against its expected SHA-256 checksum text.
pub fn verify_sha256_file(
    path: &Path,
    expected_checksum_text: &str,
) -> Result<String, UpdateError> {
    let bytes = std::fs::read(path)
        .map_err(|e| UpdateError::Failed(format!("Could not read downloaded installer: {e}")))?;
    verify_sha256_bytes(&bytes, expected_checksum_text)
}

/// Check the configured GitHub Releases endpoint for a newer release.
///
/// Strictly enforces `local_only` BEFORE any other check so zero outbound
/// network requests can ever leave the process when privacy mode is enabled.
pub async fn check_for_update(local_only: bool) -> Result<UpdateCheckResult, UpdateError> {
    if local_only {
        return Err(UpdateError::LocalOnly);
    }
    if !UPDATES_ENABLED {
        return Err(updates_disabled_error());
    }
    let release = skarn_ai::updates::check_latest_release(CURRENT_VERSION)
        .await
        .map_err(|e| UpdateError::Failed(format!("Update request failed: {e}")))?;
    Ok(evaluate_release_info(CURRENT_VERSION, release))
}

/// Wiremock-friendly release check seam enforcing `local_only` before touching the network.
#[cfg(test)]
pub async fn check_for_update_at(
    url: &str,
    current: &str,
    local_only: bool,
) -> Result<UpdateCheckResult, UpdateError> {
    if local_only {
        return Err(UpdateError::LocalOnly);
    }
    let release = skarn_ai::updates::check_latest_release_at(url, current)
        .await
        .map_err(|e| UpdateError::Failed(format!("Update request failed: {e}")))?;
    Ok(evaluate_release_info(current, release))
}

/// Fetch `SHA256SUMS.txt` + `SHA256SUMS.txt.minisig`, verify the Ed25519 Minisign
/// signature and trusted comment (`tag:` + `repo:`), download the platform artifact,
/// and verify its SHA-256 against the cryptographically verified manifest.
///
/// Caller MUST only invoke this after explicit user confirmation.
pub async fn download_and_verify_update(
    release: &UpdateCheckResult,
    local_only: bool,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<PathBuf, UpdateError> {
    if local_only {
        return Err(UpdateError::LocalOnly);
    }
    if !UPDATES_ENABLED {
        return Err(updates_disabled_error());
    }
    download_and_verify_update_with_key(
        release,
        local_only,
        SKARN_RELEASE_MINISIGN_PUBKEY,
        release_slug(),
        &update_dir(),
        progress,
    )
    .await
}

/// Testable core verification pipeline accepting an explicit Minisign public key,
/// repository slug, and destination directory. Always fails closed.
pub async fn download_and_verify_update_with_key(
    release: &UpdateCheckResult,
    local_only: bool,
    pubkey_b64: &str,
    expected_repo: &str,
    dest_dir: &Path,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<PathBuf, UpdateError> {
    if local_only {
        return Err(UpdateError::LocalOnly);
    }
    if !release.newer {
        return Err(UpdateError::Failed(format!(
            "Skarn {} is already the latest release.",
            release.current_version
        )));
    }
    let installer = release.installer.as_ref().ok_or_else(|| {
        UpdateError::Failed("This release has no compatible package for your platform.".into())
    })?;
    let manifest_asset = release.checksums_manifest.as_ref().ok_or_else(|| {
        UpdateError::Failed(
            "This release is missing SHA256SUMS.txt; refusing to download an unverified update."
                .into(),
        )
    })?;
    let signature_asset = release.checksums_signature.as_ref().ok_or_else(|| {
        UpdateError::Failed(
            "This release is missing SHA256SUMS.txt.minisig; refusing to download an unsigned update."
                .into(),
        )
    })?;

    // 1. Fetch manifest and detached Minisign signature BEFORE downloading any binary.
    let sums_bytes = fetch_bytes_asset_raw(&manifest_asset.download_url, "SHA256SUMS.txt")
        .await
        .map_err(|e| UpdateError::Failed(format!("Checksum manifest download failed: {e}")))?;
    let sig_bytes = fetch_bytes_asset_raw(&signature_asset.download_url, "SHA256SUMS.txt.minisig")
        .await
        .map_err(|e| UpdateError::Failed(format!("Signature download failed: {e}")))?;
    let sig_text = String::from_utf8(sig_bytes).map_err(|_| {
        UpdateError::Failed("SHA256SUMS.txt.minisig is not valid UTF-8 text.".into())
    })?;

    // 2. Cryptographically verify SHA256SUMS.txt + trusted comment tag & repo.
    verify_sha256sums_signature(
        &sums_bytes,
        &sig_text,
        pubkey_b64,
        &release.latest_tag,
        expected_repo,
    )
    .map_err(|e| UpdateError::Failed(format!("Release signature rejected: {e}")))?;

    // 3. Extract the expected SHA-256 digest for the exact leaf artifact name.
    let sums_text = String::from_utf8(sums_bytes)
        .map_err(|_| UpdateError::Failed("SHA256SUMS.txt is not valid UTF-8 text.".into()))?;
    let expected_sha256 = parse_sha256sums_entry(&sums_text, &installer.name).ok_or_else(|| {
        UpdateError::Failed(format!(
            "Verified SHA256SUMS.txt has no valid entry for '{}'.",
            installer.name
        ))
    })?;

    // 4. Stream download to `.part`, verify SHA-256, remove `.part` on failure, rename on match.
    let staged = download_installer_raw(installer, &expected_sha256, dest_dir, progress)
        .await
        .map_err(|e| UpdateError::Failed(format!("Update download failed: {e}")))?;

    // 5. Re-verify final staged file on disk before returning it for execution.
    if let Err(err) = verify_sha256_file(&staged, &expected_sha256) {
        let _ = std::fs::remove_file(&staged);
        return Err(err);
    }

    // 6. Optional Windows Authenticode gate (log-only while REQUIRE_AUTHENTICODE == false).
    #[cfg(windows)]
    {
        if let Err(err) = verify_authenticode(&staged) {
            if REQUIRE_AUTHENTICODE {
                let _ = std::fs::remove_file(&staged);
                return Err(err);
            }
            eprintln!(
                "[skarn-updates] Authenticode check skipped (REQUIRE_AUTHENTICODE=false): {}",
                err.message()
            );
        }
    }

    Ok(staged)
}

#[cfg(windows)]
pub fn verify_authenticode(setup: &Path) -> Result<(), UpdateError> {
    // Pass path through environment variable, never interpolated into PowerShell command text.
    let output = skarn_core::hidden_std_command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "if ((Get-AuthenticodeSignature -LiteralPath $env:SKARN_UPDATE_INSTALLER).Status -ne 'Valid') { exit 1 }",
        ])
        .env("SKARN_UPDATE_INSTALLER", setup)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| UpdateError::Failed(format!("Could not verify installer signature: {e}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(UpdateError::Failed(
            "Installer Authenticode signature is not valid; refusing to install it.".into(),
        ))
    }
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn verify_authenticode(_: &Path) -> Result<(), UpdateError> {
    Err(UpdateError::Failed(
        "Authenticode verification is supported on Windows only.".into(),
    ))
}

/// Apply a verified update artifact on the running platform.
pub fn install_verified_update(
    setup: &Path,
    release_url: &str,
) -> Result<InstallOutcome, UpdateError> {
    #[cfg(windows)]
    {
        launch_windows_installer(setup, release_url)
    }
    #[cfg(target_os = "linux")]
    {
        let current_exe = std::env::current_exe()
            .map_err(|e| UpdateError::Failed(format!("Cannot resolve the running binary: {e}")))?;
        install_linux_update(setup, &current_exe, release_url)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = setup;
        Err(UpdateError::LaunchBlocked {
            message: "Automatic in-app installation is not supported on this OS. Download the release manually.".into(),
            release_url: release_url.to_string(),
        })
    }
}

/// Spawn the verified Windows Inno Setup installer directly (zero shell interpolation)
/// with `/SILENT /CLOSEAPPLICATIONS /RESTARTAPPLICATIONS`.
#[cfg(windows)]
fn launch_windows_installer(
    setup: &Path,
    release_url: &str,
) -> Result<InstallOutcome, UpdateError> {
    let mut command = std::process::Command::new(setup);
    command
        .args(["/SILENT", "/CLOSEAPPLICATIONS", "/RESTARTAPPLICATIONS"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    match command.spawn() {
        Ok(_) => Ok(InstallOutcome::ExitToComplete),
        Err(err) => {
            let os_code = err.raw_os_error();
            let message = match os_code {
                Some(4551) | Some(1260) | Some(5) => format!(
                    "Windows security policy (for example Smart App Control) blocked launching the verified installer ({}). Open the GitHub Release page to download and run it manually.",
                    setup.display()
                ),
                _ => format!(
                    "Could not start the verified installer ({}): {err}. You can open the GitHub Release page to run it manually.",
                    setup.display()
                ),
            };
            Err(UpdateError::LaunchBlocked {
                message,
                release_url: release_url.to_string(),
            })
        }
    }
}

/// Locate an executable on `PATH` without invoking a shell.
#[cfg(any(target_os = "linux", test))]
fn find_executable_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Convert a completed `pkexec apt-get install` result into an install outcome.
#[cfg(any(target_os = "linux", test))]
fn finish_deb_install_output(
    artifact: &Path,
    manual_cmd: &str,
    output: std::io::Result<std::process::Output>,
) -> Result<InstallOutcome, UpdateError> {
    match output {
        Ok(out) if out.status.success() => Ok(InstallOutcome::RestartRequired),
        Ok(out) => {
            let code = out.status.code();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let reason = if matches!(code, Some(126 | 127)) {
                "Authorization was cancelled or denied.".to_string()
            } else if !stderr.is_empty() {
                stderr
            } else if let Some(c) = code {
                format!("Package installer exited with status {c}.")
            } else {
                "Package installer terminated abnormally.".to_string()
            };
            Err(UpdateError::Failed(format!(
                "Automatic .deb install failed: {reason} Run `{manual_cmd}` manually (package: {}).",
                artifact.display()
            )))
        }
        Err(_) => Ok(InstallOutcome::ManualInstall {
            path: artifact.to_path_buf(),
            command: manual_cmd.to_string(),
        }),
    }
}

/// Apply a verified Linux `.tar.gz` or `.deb` artifact.
#[cfg(any(target_os = "linux", test))]
#[allow(dead_code)]
fn install_linux_update(
    artifact: &Path,
    current_exe: &Path,
    _release_url: &str,
) -> Result<InstallOutcome, UpdateError> {
    let file_name = artifact
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();

    if file_name.ends_with(".tar.gz") {
        atomic_swap_tarball_binary(artifact, current_exe)
    } else if file_name.ends_with(".deb") {
        let manual_cmd = format!("sudo apt install '{}'", artifact.display());
        if let Some(pkexec) = find_executable_in_path("pkexec") {
            let output = std::process::Command::new(pkexec)
                .args(["apt-get", "install", "-y", "--"])
                .arg(artifact)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .output();
            return finish_deb_install_output(artifact, &manual_cmd, output);
        }
        Ok(InstallOutcome::ManualInstall {
            path: artifact.to_path_buf(),
            command: manual_cmd,
        })
    } else {
        Err(UpdateError::Failed(format!(
            "Unsupported Linux update package: {file_name}"
        )))
    }
}

/// Extract the verified `skarn` binary from a release `.tar.gz` archive into a
/// sibling staging file beside `target_exe` and atomically rename it into place.
///
/// Falls back to [`InstallOutcome::ManualInstall`] when the target directory is
/// not writable.
#[cfg(any(target_os = "linux", test))]
pub fn atomic_swap_tarball_binary(
    tarball: &Path,
    target_exe: &Path,
) -> Result<InstallOutcome, UpdateError> {
    let file_name = tarball
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| UpdateError::Failed("Invalid tarball path.".into()))?;
    let archive_stem = file_name
        .strip_suffix(".tar.gz")
        .ok_or_else(|| UpdateError::Failed("Update archive is not a .tar.gz file.".into()))?;
    let manual_outcome = || InstallOutcome::ManualInstall {
        path: tarball.to_path_buf(),
        command: format!(
            "tar -xzf '{}' && ./{archive_stem}/install.sh",
            tarball.display()
        ),
    };

    let target_dir = target_exe.parent().ok_or_else(|| {
        UpdateError::Failed("Cannot resolve parent directory of running executable.".into())
    })?;

    // Check directory writability by actually creating a sibling temp file (avoids TOCTOU).
    let staged_path = target_dir.join(format!(".skarn-update.{}", std::process::id()));
    let _ = std::fs::remove_file(&staged_path);
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged_path)
    {
        Ok(file) => drop(file),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            return Ok(manual_outcome());
        }
        Err(err) => {
            return Err(UpdateError::Failed(format!(
                "Could not stage update binary in {}: {err}",
                target_dir.display()
            )));
        }
    }

    let extract_dir = std::env::temp_dir().join(format!(
        "skarn-update-extract-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let cleanup = |staged: &Path, extract: &Path| {
        let _ = std::fs::remove_file(staged);
        let _ = std::fs::remove_dir_all(extract);
    };

    if let Err(err) = std::fs::create_dir_all(&extract_dir) {
        cleanup(&staged_path, &extract_dir);
        return Err(UpdateError::Failed(format!(
            "Could not create temporary extraction directory: {err}"
        )));
    }

    // Extract only the expected member `<stem>/bin/skarn` without shell interpolation.
    let expected_member = format!("{archive_stem}/bin/skarn");
    let status = std::process::Command::new("tar")
        .args(["-xzf"])
        .arg(tarball)
        .args(["-C"])
        .arg(&extract_dir)
        .arg(&expected_member)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output();

    let output = match status {
        Ok(out) => out,
        Err(err) => {
            cleanup(&staged_path, &extract_dir);
            return Err(UpdateError::Failed(format!(
                "Failed to run tar to extract update: {err}"
            )));
        }
    };
    if !output.status.success() {
        cleanup(&staged_path, &extract_dir);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(UpdateError::Failed(format!(
            "Failed to extract {expected_member} from update archive: {}",
            stderr.trim()
        )));
    }

    let extracted_bin = extract_dir.join(archive_stem).join("bin").join("skarn");
    let meta = match std::fs::symlink_metadata(&extracted_bin) {
        Ok(m) => m,
        Err(err) => {
            cleanup(&staged_path, &extract_dir);
            return Err(UpdateError::Failed(format!(
                "Extracted binary missing ({expected_member}): {err}"
            )));
        }
    };
    if !meta.file_type().is_file() {
        cleanup(&staged_path, &extract_dir);
        return Err(UpdateError::Failed(
            "Extracted update binary is not a regular file (refusing symlink or special file)."
                .into(),
        ));
    }

    if let Err(err) = std::fs::copy(&extracted_bin, &staged_path) {
        cleanup(&staged_path, &extract_dir);
        return Err(UpdateError::Failed(format!(
            "Failed to stage updated binary: {err}"
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) =
            std::fs::set_permissions(&staged_path, std::fs::Permissions::from_mode(0o755))
        {
            cleanup(&staged_path, &extract_dir);
            return Err(UpdateError::Failed(format!(
                "Failed to mark staged binary executable: {err}"
            )));
        }
    }

    if let Err(err) = std::fs::rename(&staged_path, target_exe) {
        cleanup(&staged_path, &extract_dir);
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            return Ok(manual_outcome());
        }
        return Err(UpdateError::Failed(format!(
            "Failed to swap updated binary into place: {err}"
        )));
    }

    let _ = std::fs::remove_dir_all(&extract_dir);
    Ok(InstallOutcome::RestartRequired)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_MINISIGN_PUBKEY: &str = "RWSaa+s23oDkOUE8MKaUJW0wLP6kaHjY2VesChVslpPCEqA44BKgMvYi";
    const TEST_PAYLOAD: &[u8] = b"skarn-signed-artifact-payload";
    const TEST_SHA256SUMS: &str = "\
5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487  Skarn-Setup-0.2.1.exe
5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487  skarn-0.2.1-x86_64-linux.tar.gz
5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487  skarn_0.2.1_amd64.deb
";
    const TEST_SIG_VALID_V021: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkOSfdtm03kynJ5QQmBa461fvxa7ie5v1lugAVDDXnrAXs0Gl0zu72DS55wuM9K0o5ZTJ2J/dkUSiqqUmxJszuVA0=
trusted comment: tag:v0.2.1 repo:codeREDxbt/Skarn
xmKEieQzDVCj3l+i16gKxi8xNYu4njzhR9uCTOZEws65YfeIA0S7xkxcZBcETRVel89V+ojPAl6wiIthpHrhDQ==";
    const TEST_SIG_WRONG_TAG: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkOeVmjPVB+6rOo9PkXvNg3BCu8bUt6cThWuP5gPe0Rm+xZxoIyL6R1IU9FBl6DxJpHTpusql0isIKuhZyNHdMpgA=
trusted comment: tag:v0.2.0 repo:codeREDxbt/Skarn
6o3rHbOZTfcEOs7bZZ0Sq81ZQhXnd+DfTspCNjtDCzW2U+/NYoqGJpaLivMxSYt7NdXSvmcST2F2Q009fbwxAg==";
    const TEST_SIG_WRONG_REPO: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkObr2G3MSNjriuU46tl+/kodpPxHIJFNR6F0lGASvLx3AtTACqqW1hmt0WBqC9mqyb95yIQvd5Sst32KuocoZywI=
trusted comment: tag:v0.2.1 repo:attacker/Skarn
0dMQSTUaCHasnMyIHuaUhFWvqjjUykLnSJlEEJyUkXtjv8xitiyq/RDmlvZCuVb5kv0EruHBvRigv8fbe+hrCA==";

    fn sample_release_with_urls(
        installer_url: String,
        manifest_url: Option<String>,
        sig_url: Option<String>,
    ) -> UpdateCheckResult {
        UpdateCheckResult {
            current_version: "0.2.0".into(),
            latest_tag: "v0.2.1".into(),
            newer: true,
            release_url: format!("{REPOSITORY_URL}/releases/tag/v0.2.1"),
            installer_available: manifest_url.is_some() && sig_url.is_some(),
            installer: Some(ReleaseAsset {
                name: "Skarn-Setup-0.2.1.exe".into(),
                download_url: installer_url,
                size: TEST_PAYLOAD.len() as u64,
            }),
            checksum: None,
            checksums_manifest: manifest_url.map(|url| ReleaseAsset {
                name: "SHA256SUMS.txt".into(),
                download_url: url,
                size: TEST_SHA256SUMS.len() as u64,
            }),
            checksums_signature: sig_url.map(|url| ReleaseAsset {
                name: "SHA256SUMS.txt.minisig".into(),
                download_url: url,
                size: TEST_SIG_VALID_V021.len() as u64,
            }),
            release_notes: None,
        }
    }

    #[test]
    fn current_version_and_security_flags_match_v020() {
        let parsed = parse_semver_triple(CURRENT_VERSION).expect("valid semver triple");
        assert_eq!(parsed, (0, 2, 2), "Current GPUI workspace version is 0.2.2");
        assert_eq!(
            latest_release_url(),
            "https://api.github.com/repos/codeREDxbt/Skarn/releases/latest"
        );
        const {
            assert!(UPDATES_ENABLED);
            assert!(!REQUIRE_AUTHENTICODE);
        }
    }

    #[test]
    fn platform_artifact_selection_and_linux_kind_detection() {
        // Debian/Ubuntu host with dpkg+apt and ownership/distro match -> Deb
        assert_eq!(
            detect_linux_install_kind_with(Path::new("/usr/bin/skarn"), true, true, true),
            LinuxInstallKind::Deb
        );
        assert_eq!(
            detect_linux_install_kind_with(Path::new("/usr/bin/skarn"), true, false, true),
            LinuxInstallKind::Deb
        );
        // Arch / Fedora / NixOS host at /usr/bin/skarn without dpkg/apt -> NOT Deb
        assert_eq!(
            detect_linux_install_kind_with(Path::new("/usr/bin/skarn"), false, false, false),
            LinuxInstallKind::Tarball
        );
        assert_eq!(
            detect_linux_install_kind_with(Path::new("/usr/bin/skarn"), true, false, false),
            LinuxInstallKind::Tarball
        );
        // User-local install stays Tarball even on Debian
        assert_eq!(
            detect_linux_install_kind_with(
                Path::new("/home/user/.local/skarn.app/bin/skarn"),
                true,
                false,
                true
            ),
            LinuxInstallKind::Tarball
        );
        assert!(is_debian_family_text("ID=ubuntu\nID_LIKE=debian\n"));
        assert!(!is_debian_family_text("ID=arch\nID_LIKE=archlinux\n"));

        // Non-zero exit code / polkit denial must NOT report RestartRequired.
        let deb_path = Path::new("/tmp/skarn_0.2.1_amd64.deb");
        let cmd = "sudo apt install '/tmp/skarn_0.2.1_amd64.deb'";
        let exit_status = |code: i32| {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(code << 8)
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(code as u32)
            }
        };
        assert_eq!(
            finish_deb_install_output(
                deb_path,
                cmd,
                Ok(std::process::Output {
                    status: exit_status(0),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                }),
            ),
            Ok(InstallOutcome::RestartRequired)
        );
        let denied = finish_deb_install_output(
            deb_path,
            cmd,
            Ok(std::process::Output {
                status: exit_status(126),
                stdout: Vec::new(),
                stderr: Vec::new(),
            }),
        );
        assert!(
            matches!(denied, Err(UpdateError::Failed(ref msg)) if msg.contains("cancelled or denied"))
        );
        let failed = finish_deb_install_output(
            deb_path,
            cmd,
            Ok(std::process::Output {
                status: exit_status(1),
                stdout: Vec::new(),
                stderr: b"dpkg error".to_vec(),
            }),
        );
        assert!(matches!(failed, Err(UpdateError::Failed(ref msg)) if msg.contains("dpkg error")));
        let missing = finish_deb_install_output(
            deb_path,
            cmd,
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "pkexec missing",
            )),
        );
        assert!(matches!(missing, Ok(InstallOutcome::ManualInstall { .. })));

        let info = ReleaseInfo {
            tag: "v0.2.1".into(),
            html_url: format!("{REPOSITORY_URL}/releases/tag/v0.2.1"),
            newer: true,
            installer: Some(ReleaseAsset {
                name: "Skarn-Setup-0.2.1.exe".into(),
                download_url: "https://example.invalid/win.exe".into(),
                size: 10,
            }),
            checksum: None,
            checksums_manifest: Some(ReleaseAsset {
                name: "SHA256SUMS.txt".into(),
                download_url: "https://example.invalid/SHA256SUMS.txt".into(),
                size: 10,
            }),
            checksums_signature: Some(ReleaseAsset {
                name: "SHA256SUMS.txt.minisig".into(),
                download_url: "https://example.invalid/SHA256SUMS.txt.minisig".into(),
                size: 10,
            }),
            linux_tarball: Some(ReleaseAsset {
                name: "skarn-0.2.1-x86_64-linux.tar.gz".into(),
                download_url: "https://example.invalid/linux.tar.gz".into(),
                size: 20,
            }),
            linux_deb: Some(ReleaseAsset {
                name: "skarn_0.2.1_amd64.deb".into(),
                download_url: "https://example.invalid/linux.deb".into(),
                size: 30,
            }),
            body: None,
        };

        assert_eq!(
            select_artifact_for_platform(&info, "windows", LinuxInstallKind::Tarball)
                .unwrap()
                .name,
            "Skarn-Setup-0.2.1.exe"
        );
        assert_eq!(
            select_artifact_for_platform(&info, "linux", LinuxInstallKind::Tarball)
                .unwrap()
                .name,
            "skarn-0.2.1-x86_64-linux.tar.gz"
        );
        assert_eq!(
            select_artifact_for_platform(&info, "linux", LinuxInstallKind::Deb)
                .unwrap()
                .name,
            "skarn_0.2.1_amd64.deb"
        );
    }

    #[test]
    fn semver_comparison_covers_gpui_progression_and_rejects_malformed() {
        let url = |tag: &str| format!("{REPOSITORY_URL}/releases/tag/{tag}");
        assert!(is_newer_gpui_release(
            "0.2.0",
            "v0.2.1",
            &url("v0.2.1"),
            Some("Skarn-Setup-0.2.1.exe")
        ));
        assert!(is_newer_gpui_release(
            "0.2.0",
            "v0.2.1",
            &url("v0.2.1"),
            Some("skarn-0.2.1-x86_64-linux.tar.gz")
        ));
        assert!(is_newer_gpui_release(
            "0.2.0",
            "v0.2.1",
            &url("v0.2.1"),
            Some("skarn_0.2.1_amd64.deb")
        ));
        assert!(is_newer_gpui_release(
            "0.2.0",
            "v1.0.0",
            &url("v1.0.0"),
            Some("Skarn-Setup-1.0.0.exe")
        ));
        assert!(!is_newer_gpui_release(
            "0.2.0",
            "v0.2.0",
            &url("v0.2.0"),
            None
        ));
        assert!(!is_newer_gpui_release(
            "0.2.0",
            "v0.1.9",
            &url("v0.1.9"),
            None
        ));
        assert!(!is_newer_gpui_release(
            "0.2.0",
            "nightly",
            &url("nightly"),
            None
        ));
        assert!(!is_newer_gpui_release(
            "0.2.0",
            "v0.2.1-rc1",
            &url("v0.2.1-rc1"),
            None
        ));
    }

    #[test]
    fn legacy_archived_tauri_and_foreign_repo_releases_are_ignored() {
        let legacy_repo = "https://github.com/ToxicAngelX/Selora-IDE/releases/tag/v9.9.9"; // skarn-allow-legacy-fixture
        assert!(is_legacy_tauri_release("v9.9.9", legacy_repo, None));
        assert!(!is_newer_gpui_release("0.2.0", "v9.9.9", legacy_repo, None));

        let same_repo = format!("{REPOSITORY_URL}/releases/tag/v1.0.1");
        assert!(is_legacy_tauri_release("tauri-v1.0.1", &same_repo, None));
        assert!(is_legacy_tauri_release("v1.0.1-legacy", &same_repo, None));
        assert!(is_legacy_tauri_release(
            "v1.0.1",
            &same_repo,
            Some("Selora-IDE-Setup-1.0.1.exe") // skarn-allow-legacy-fixture
        ));

        let evaluated = evaluate_release_info(
            "0.2.0",
            ReleaseInfo {
                tag: "v9.9.9".into(),
                html_url: legacy_repo.into(),
                newer: true,
                installer: Some(ReleaseAsset {
                    name: "Skarn-Setup-9.9.9.exe".into(),
                    download_url: "https://example.invalid/setup.exe".into(),
                    size: 10,
                }),
                checksum: None,
                checksums_manifest: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt".into(),
                    size: 64,
                }),
                checksums_signature: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt.minisig".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt.minisig".into(),
                    size: 64,
                }),
                linux_tarball: None,
                linux_deb: None,
                body: None,
            },
        );
        assert!(!evaluated.newer);
        assert!(!evaluated.installer_available);
        assert!(evaluated.installer.is_none());
        assert!(evaluated.checksums_manifest.is_none());
        assert!(evaluated.checksums_signature.is_none());
    }

    #[tokio::test]
    async fn loopback_full_pipeline_verifies_valid_release_and_blocks_tampering_before_download() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SHA256SUMS))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt.minisig"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SIG_VALID_V021))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/Skarn-Setup-0.2.1.exe"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(TEST_PAYLOAD))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().expect("tempdir");
        let release = sample_release_with_urls(
            format!("{}/Skarn-Setup-0.2.1.exe", server.uri()),
            Some(format!("{}/SHA256SUMS.txt", server.uri())),
            Some(format!("{}/SHA256SUMS.txt.minisig", server.uri())),
        );
        let staged = download_and_verify_update_with_key(
            &release,
            false,
            TEST_MINISIGN_PUBKEY,
            "codeREDxbt/Skarn",
            dir.path(),
            &|_, _| {},
        )
        .await
        .expect("signed loopback update succeeds");
        assert!(staged.exists());
        assert_eq!(std::fs::read(&staged).unwrap(), TEST_PAYLOAD);
        server.verify().await;

        // Now verify missing/wrong-tag/wrong-repo fail closed WITHOUT downloading the binary.
        let bad_server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SHA256SUMS))
            .mount(&bad_server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/wrong-tag.minisig"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SIG_WRONG_TAG))
            .mount(&bad_server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/wrong-repo.minisig"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SIG_WRONG_REPO))
            .mount(&bad_server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/never-download.exe"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(TEST_PAYLOAD))
            .expect(0)
            .mount(&bad_server)
            .await;

        for sig_opt in [
            None,
            Some(format!("{}/wrong-tag.minisig", bad_server.uri())),
            Some(format!("{}/wrong-repo.minisig", bad_server.uri())),
        ] {
            let bad_release = sample_release_with_urls(
                format!("{}/never-download.exe", bad_server.uri()),
                Some(format!("{}/SHA256SUMS.txt", bad_server.uri())),
                sig_opt,
            );
            let bad_dir = tempfile::tempdir().expect("tempdir");
            let err = download_and_verify_update_with_key(
                &bad_release,
                false,
                TEST_MINISIGN_PUBKEY,
                "codeREDxbt/Skarn",
                bad_dir.path(),
                &|_, _| {},
            )
            .await
            .expect_err("unsigned or mismatched release must fail closed");
            assert_eq!(err.code(), "update_failed");
            assert!(
                std::fs::read_dir(bad_dir.path()).unwrap().count() == 0,
                "failed verification must leave zero staged files"
            );
        }
        bad_server.verify().await;
    }

    #[tokio::test]
    async fn loopback_tampered_binary_deletes_staged_files() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SHA256SUMS))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt.minisig"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SIG_VALID_V021))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/Skarn-Setup-0.2.1.exe"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(b"corrupted-binary"))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().expect("tempdir");
        let release = sample_release_with_urls(
            format!("{}/Skarn-Setup-0.2.1.exe", server.uri()),
            Some(format!("{}/SHA256SUMS.txt", server.uri())),
            Some(format!("{}/SHA256SUMS.txt.minisig", server.uri())),
        );
        assert!(download_and_verify_update_with_key(
            &release,
            false,
            TEST_MINISIGN_PUBKEY,
            "codeREDxbt/Skarn",
            dir.path(),
            &|_, _| {},
        )
        .await
        .is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn sha256_verification_accepts_matching_digest_and_rejects_tampering() {
        let payload = b"skarn-gpui-installer-fixture";
        let digest = Sha256::digest(payload);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let sidecar = format!("{}  Skarn-Setup-0.2.1.exe\n", hex.to_ascii_uppercase());

        assert_eq!(verify_sha256_bytes(payload, &sidecar).unwrap(), hex);
        assert!(verify_sha256_bytes(b"tampered", &sidecar).is_err());
        assert!(verify_sha256_bytes(payload, "<html>error</html>").is_err());
    }

    #[test]
    fn atomic_swap_tarball_replaces_binary_cleanly() {
        if find_executable_in_path("tar").is_none() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let archive_src = dir.path().join("skarn-0.2.1-x86_64-linux").join("bin");
        std::fs::create_dir_all(&archive_src).unwrap();
        let new_bin = archive_src.join("skarn");
        std::fs::write(&new_bin, b"new-skarn-binary-v0.2.1").unwrap();

        let tarball = dir.path().join("skarn-0.2.1-x86_64-linux.tar.gz");
        let status = std::process::Command::new("tar")
            .args(["-czf"])
            .arg(&tarball)
            .args(["-C"])
            .arg(dir.path())
            .arg("skarn-0.2.1-x86_64-linux")
            .status()
            .expect("tar create");
        assert!(status.success());

        let install_dir = dir.path().join("install");
        std::fs::create_dir_all(&install_dir).unwrap();
        let target_exe = install_dir.join("skarn");
        std::fs::write(&target_exe, b"old-skarn-binary-v0.2.0").unwrap();

        let outcome = atomic_swap_tarball_binary(&tarball, &target_exe).expect("swap succeeds");
        assert_eq!(outcome, InstallOutcome::RestartRequired);
        assert_eq!(
            std::fs::read(&target_exe).unwrap(),
            b"new-skarn-binary-v0.2.1"
        );
        assert!(!install_dir
            .join(format!(".skarn-update.{}", std::process::id()))
            .exists());
    }

    #[tokio::test]
    async fn local_only_strictly_blocks_check_and_download_with_zero_network_calls() {
        let err = check_for_update(true)
            .await
            .expect_err("local_only must block check_for_update");
        assert_eq!(err, UpdateError::LocalOnly);
        assert_eq!(err.code(), "local_only_blocked");
        assert!(!err.retryable());

        let seam_err = check_for_update_at("http://127.0.0.1:9/unreachable", "0.2.0", true)
            .await
            .expect_err("local_only must block before connecting");
        assert_eq!(seam_err, UpdateError::LocalOnly);

        let dummy_release = sample_release_with_urls(
            "http://127.0.0.1:9/setup.exe".into(),
            Some("http://127.0.0.1:9/SHA256SUMS.txt".into()),
            Some("http://127.0.0.1:9/SHA256SUMS.txt.minisig".into()),
        );
        let dl_err = download_and_verify_update(&dummy_release, true, &|_, _| {})
            .await
            .expect_err("local_only must block download_and_verify_update");
        assert_eq!(dl_err, UpdateError::LocalOnly);
    }

    #[cfg(windows)]
    #[test]
    fn unsigned_or_missing_installer_is_rejected_when_authenticode_called() {
        let missing = update_dir().join("skarn-gpui-nonexistent-sig-test.exe");
        assert!(verify_authenticode(&missing).is_err());
        let unsigned =
            std::env::temp_dir().join(format!("skarn-gpui-unsigned-{}.exe", std::process::id()));
        std::fs::write(&unsigned, b"unsigned installer").expect("write temp unsigned");
        let res = verify_authenticode(&unsigned);
        let _ = std::fs::remove_file(&unsigned);
        assert!(res.is_err());
    }

    #[test]
    fn current_linux_install_kind_is_memoized_and_consistent() {
        let first = current_linux_install_kind();
        let second = current_linux_install_kind();
        assert_eq!(first, second);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(first, LinuxInstallKind::Tarball);
    }

    #[test]
    fn release_notes_and_changelog_extraction_format_and_fallback_cleanly() {
        assert_eq!(format_release_notes(None), None);
        assert_eq!(format_release_notes(Some("   \r\n\t  ")), None);

        let sample = "## Added\r\n\r\n- **Faster thumbnails** ([PR #70](https://example.com/70))\r\n* `LRU` cache cap\r\n\r\n\r\nFixed leak\r\n";
        let formatted = format_release_notes(Some(sample)).expect("formatted notes");
        assert_eq!(
            formatted,
            "Added\n\n• Faster thumbnails (PR #70)\n• LRU cache cap\n\nFixed leak"
        );

        let changelog = "\
# Changelog\n\n\
## [Unreleased]\n\n\
## [0.2.1] - 2026-12-31\n\
### Added\n\
- **Reasoning controls**\n\n\
## [0.2.0] - 2026-12-30\n\
- Older entry\n";
        let section = extract_changelog_section(changelog, "v0.2.1").expect("section");
        assert!(section.contains("Reasoning controls"));
        assert!(!section.contains("Older entry"));
        assert_eq!(extract_changelog_section(changelog, "9.9.9"), None);

        let current = current_version_highlights();
        assert!(!current.trim().is_empty());
    }
}
