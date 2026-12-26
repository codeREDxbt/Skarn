//! Native GPUI auto-updater (`updates.rs`).
//!
//! Preserves all security and verification invariants from the retired Tauri
//! shell 1:1 while keeping zero dependency on Tauri/WebView2:
//! - Derives the GitHub Releases endpoint strictly from `[workspace.package] repository`
//!   (`CARGO_PKG_REPOSITORY`) via `skarn_ai::updates`.
//! - Strictly blocks ALL outbound network requests when `local_only == true`
//!   (checked before any other guard).
//! - Honors `skarn_ai::updates::UPDATES_ENABLED` kill-switch until live signed
//!   GPUI releases are published.
//! - Compares numeric semver triples cleanly (`0.1.0 -> 0.1.1 -> 0.2.0 -> 1.0.0`)
//!   and ignores legacy archived Tauri releases and non-matching repositories.
//! - Downloads `Skarn-Setup-<version>.exe` + `.sha256` only on explicit user
//!   confirmation, verifies SHA-256 and Authenticode before launching Inno Setup
//!   silently with `/CLOSEAPPLICATIONS /NORESTART`.

use std::fmt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use skarn_ai::updates::{parse_checksum, ReleaseAsset, ReleaseInfo};

/// Stage 0/G6 kill-switch mirrored from [`skarn_ai::updates::UPDATES_ENABLED`].
pub const UPDATES_ENABLED: bool = skarn_ai::updates::UPDATES_ENABLED;

/// Running build version from the workspace manifest (`0.1.x` for the GPUI era).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Canonical repository URL from `[workspace.package] repository`.
pub const REPOSITORY_URL: &str = env!("CARGO_PKG_REPOSITORY");

/// GitHub API endpoint derived from [`REPOSITORY_URL`].
#[cfg(test)]
pub fn latest_release_url() -> String {
    skarn_ai::updates::latest_release_url()
}

/// Typed updater error preserving stable error codes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateError {
    /// Blocked by workspace `local_only` privacy mode (zero network calls).
    LocalOnly,
    /// Blocked by the compile-time `UPDATES_ENABLED` kill-switch (zero network calls).
    Disabled(String),
    /// Network, verification, signature, or launch failure.
    Failed(String),
}

impl UpdateError {
    #[cfg(test)]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::LocalOnly => "local_only_blocked",
            Self::Disabled(_) => "updates_disabled",
            Self::Failed(_) => "update_failed",
        }
    }

    #[cfg(test)]
    pub const fn retryable(&self) -> bool {
        matches!(self, Self::Failed(_))
    }

    pub fn message(&self) -> &str {
        match self {
            Self::LocalOnly => {
                "Update checks are blocked while Local-only privacy mode is enabled."
            }
            Self::Disabled(msg) | Self::Failed(msg) => msg.as_str(),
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

/// Result of checking the release feed against [`CURRENT_VERSION`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_tag: String,
    pub newer: bool,
    pub release_url: String,
    pub installer_available: bool,
    pub installer: Option<ReleaseAsset>,
    pub checksum: Option<ReleaseAsset>,
}

/// UI state machine surfaced in Settings -> Updates.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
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
    BlockedLocalOnly,
    Disabled(String),
    Failed(String),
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
        let lower = name.trim().to_ascii_lowercase();
        let expected_ver = tag_lower.strip_prefix('v').unwrap_or(&tag_lower);
        let expected_name = format!("skarn-setup-{expected_ver}.exe");
        if lower != expected_name {
            return true;
        }
    }

    false
}

/// Evaluate whether `latest` is a strictly newer, non-legacy GPUI release.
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
    let installer_name = info.installer.as_ref().map(|a| a.name.as_str());
    let legacy = is_legacy_tauri_release(&info.tag, &info.html_url, installer_name);
    let newer =
        !legacy && is_newer_gpui_release(current, &info.tag, &info.html_url, installer_name);
    let installer = if legacy { None } else { info.installer };
    let checksum = if legacy { None } else { info.checksum };
    let installer_available = installer.is_some() && checksum.is_some();

    UpdateCheckResult {
        current_version: current.to_string(),
        latest_tag: info.tag,
        newer,
        release_url: info.html_url,
        installer_available,
        installer,
        checksum,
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

/// Verify an on-disk installer file against its published `.sha256` checksum text.
pub fn verify_sha256_file(
    path: &Path,
    expected_checksum_text: &str,
) -> Result<String, UpdateError> {
    let bytes = std::fs::read(path)
        .map_err(|e| UpdateError::Failed(format!("Could not read downloaded installer: {e}")))?;
    verify_sha256_bytes(&bytes, expected_checksum_text)
}

/// Check the configured GitHub Releases endpoint for a newer GPUI release.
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

/// Download `release`'s installer + `.sha256`, verify digest and Authenticode signature,
/// and return the verified staging path ready for [`launch_installer`].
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
    if !release.newer {
        return Err(UpdateError::Failed(format!(
            "Skarn {} is already the latest release.",
            release.current_version
        )));
    }
    let installer = release.installer.as_ref().ok_or_else(|| {
        UpdateError::Failed("This release has no Windows installer attached.".into())
    })?;
    let checksum = release.checksum.as_ref().ok_or_else(|| {
        UpdateError::Failed(
            "This release has no published SHA-256 checksum; refusing to install it.".into(),
        )
    })?;

    let expected = skarn_ai::updates::fetch_checksum(&checksum.download_url)
        .await
        .map_err(|e| UpdateError::Failed(format!("Checksum download failed: {e}")))?;

    let setup =
        skarn_ai::updates::download_installer(installer, &expected, &update_dir(), progress)
            .await
            .map_err(|e| UpdateError::Failed(format!("Installer download failed: {e}")))?;

    if let Err(err) = verify_sha256_file(&setup, &expected) {
        let _ = std::fs::remove_file(&setup);
        return Err(err);
    }
    if let Err(err) = verify_authenticode(&setup) {
        let _ = std::fs::remove_file(&setup);
        return Err(err);
    }

    Ok(setup)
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
pub fn verify_authenticode(_: &Path) -> Result<(), UpdateError> {
    Err(UpdateError::Failed(
        "Automatic installer updates are supported on Windows only.".into(),
    ))
}

/// Spawn the verified Inno Setup installer silently and reopen Skarn after completion.
#[cfg(windows)]
pub fn launch_installer(setup: &Path) -> Result<(), UpdateError> {
    let exe = std::env::current_exe()
        .map_err(|e| UpdateError::Failed(format!("Cannot resolve the running app: {e}")))?;
    let script = format!(
        "start \"\" /wait \"{}\" /SILENT /CLOSEAPPLICATIONS /NORESTART && start \"\" \"{}\"",
        setup.display(),
        exe.display()
    );

    let mut command = std::process::Command::new("cmd");
    command
        .args(["/c", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    skarn_core::apply_no_window(&mut command);

    command.spawn().map_err(|e| {
        UpdateError::Failed(format!("Could not start the downloaded installer: {e}"))
    })?;
    Ok(())
}

/// Non-Windows stub: automatic Inno Setup installer updates are Windows-only.
#[cfg(not(windows))]
pub fn launch_installer(_: &Path) -> Result<(), UpdateError> {
    Err(UpdateError::Failed(
        "Automatic installer updates are supported on Windows only.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_version_matches_gpui_semver_triple() {
        let parsed = parse_semver_triple(CURRENT_VERSION).expect("valid semver triple");
        assert_eq!(parsed, (0, 1, 2), "Current GPUI workspace version is 0.1.2");
        assert_eq!(
            latest_release_url(),
            "https://api.github.com/repos/codeREDxbt/Skarn/releases/latest"
        );
    }

    #[test]
    fn semver_comparison_covers_gpui_progression_and_rejects_malformed() {
        let url = |tag: &str| format!("{REPOSITORY_URL}/releases/tag/{tag}");
        assert!(is_newer_gpui_release(
            "0.1.0",
            "v0.1.1",
            &url("v0.1.1"),
            Some("Skarn-Setup-0.1.1.exe")
        ));
        assert!(is_newer_gpui_release(
            "0.1.1",
            "v0.2.0",
            &url("v0.2.0"),
            Some("Skarn-Setup-0.2.0.exe")
        ));
        assert!(is_newer_gpui_release(
            "0.2.0",
            "v1.0.0",
            &url("v1.0.0"),
            Some("Skarn-Setup-1.0.0.exe")
        ));
        assert!(is_newer_gpui_release(
            "0.1.0",
            "1.0.0",
            &url("1.0.0"),
            Some("Skarn-Setup-1.0.0.exe")
        ));
        // Equal or older never offer updates.
        assert!(!is_newer_gpui_release(
            "0.1.0",
            "v0.1.0",
            &url("v0.1.0"),
            None
        ));
        assert!(!is_newer_gpui_release(
            "0.2.0",
            "v0.1.9",
            &url("v0.1.9"),
            None
        ));
        // Malformed / pre-release tags never offer updates.
        assert!(!is_newer_gpui_release(
            "0.1.0",
            "nightly",
            &url("nightly"),
            None
        ));
        assert!(!is_newer_gpui_release(
            "0.1.0",
            "v0.2.0-rc1",
            &url("v0.2.0-rc1"),
            None
        ));
        assert!(!is_newer_gpui_release("0.1.0", "v0.2", &url("v0.2"), None));
    }

    #[test]
    fn legacy_archived_tauri_and_foreign_repo_releases_are_ignored() {
        let legacy_repo = "https://github.com/ToxicAngelX/Selora-IDE/releases/tag/v9.9.9"; // skarn-allow-legacy-fixture
        assert!(is_legacy_tauri_release("v9.9.9", legacy_repo, None));
        assert!(!is_newer_gpui_release("0.1.0", "v9.9.9", legacy_repo, None));

        let same_repo = format!("{REPOSITORY_URL}/releases/tag/v1.0.1");
        assert!(is_legacy_tauri_release("tauri-v1.0.1", &same_repo, None));
        assert!(is_legacy_tauri_release("v1.0.1-legacy", &same_repo, None));
        assert!(!is_newer_gpui_release(
            "0.1.0",
            "tauri-v1.0.1",
            &same_repo,
            None
        ));

        // Legacy installer asset name is rejected even under a newer tag.
        assert!(is_legacy_tauri_release(
            "v1.0.1",
            &same_repo,
            Some("Selora-IDE-Setup-1.0.1.exe") // skarn-allow-legacy-fixture
        ));
        assert!(is_legacy_tauri_release(
            "v1.0.1",
            &same_repo,
            Some("skarn-desktop-setup.exe")
        ));

        let evaluated = evaluate_release_info(
            "0.1.0",
            ReleaseInfo {
                tag: "v9.9.9".into(),
                html_url: legacy_repo.into(),
                newer: true,
                installer: Some(ReleaseAsset {
                    name: "Skarn-Setup-9.9.9.exe".into(),
                    download_url: "https://example.invalid/setup.exe".into(),
                    size: 10,
                }),
                checksum: Some(ReleaseAsset {
                    name: "Skarn-Setup-9.9.9.exe.sha256".into(),
                    download_url: "https://example.invalid/setup.exe.sha256".into(),
                    size: 64,
                }),
            },
        );
        assert!(!evaluated.newer);
        assert!(!evaluated.installer_available);
        assert!(evaluated.installer.is_none());
        assert!(evaluated.checksum.is_none());
    }

    #[test]
    fn sha256_verification_accepts_matching_digest_and_rejects_tampering() {
        let payload = b"skarn-gpui-installer-fixture";
        let expected_hash = "2907e3b984049547775f78485e6a400a2d2f0e4f7c8a665f8245a7d7b418e89e";
        // Compute ground-truth digest dynamically so the fixture checks formatting & mismatch.
        let digest = Sha256::digest(payload);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let sidecar = format!("{}  Skarn-Setup-0.1.1.exe\n", hex.to_ascii_uppercase());

        let verified = verify_sha256_bytes(payload, &sidecar).expect("matching digest ok");
        assert_eq!(verified, hex);

        assert!(verify_sha256_bytes(b"tampered", &sidecar).is_err());
        assert!(verify_sha256_bytes(payload, expected_hash).is_err());
        assert!(verify_sha256_bytes(payload, "<html>error</html>").is_err());

        let tmp = tempfile::tempdir().expect("tempdir");
        let file_path = tmp.path().join("Skarn-Setup-0.1.1.exe");
        std::fs::write(&file_path, payload).expect("write fixture");
        assert_eq!(
            verify_sha256_file(&file_path, &sidecar).expect("file digest ok"),
            hex
        );
        std::fs::write(&file_path, b"corrupted").expect("corrupt fixture");
        assert!(verify_sha256_file(&file_path, &sidecar).is_err());
    }

    #[test]
    fn update_staging_dir_is_per_user() {
        let dir = update_dir();
        assert!(dir.ends_with("updates") || dir.ends_with("skarn-updates"));
    }

    #[tokio::test]
    async fn local_only_strictly_blocks_check_and_download_with_zero_network_calls() {
        let err = check_for_update(true)
            .await
            .expect_err("local_only must block check_for_update");
        assert_eq!(err, UpdateError::LocalOnly);
        assert_eq!(err.code(), "local_only_blocked");
        assert!(!err.retryable());

        // Even the wiremock seam (which bypasses UPDATES_ENABLED) refuses immediately when local_only is true.
        let seam_err = check_for_update_at("http://127.0.0.1:9/unreachable", "0.1.0", true)
            .await
            .expect_err("local_only must block before connecting");
        assert_eq!(seam_err, UpdateError::LocalOnly);

        let dummy_release = UpdateCheckResult {
            current_version: "0.1.0".into(),
            latest_tag: "v0.1.1".into(),
            newer: true,
            release_url: format!("{REPOSITORY_URL}/releases/tag/v0.1.1"),
            installer_available: true,
            installer: Some(ReleaseAsset {
                name: "Skarn-Setup-0.1.1.exe".into(),
                download_url: "http://127.0.0.1:9/setup.exe".into(),
                size: 16,
            }),
            checksum: Some(ReleaseAsset {
                name: "Skarn-Setup-0.1.1.exe.sha256".into(),
                download_url: "http://127.0.0.1:9/setup.exe.sha256".into(),
                size: 64,
            }),
        };
        let dl_err = download_and_verify_update(&dummy_release, true, &|_, _| {})
            .await
            .expect_err("local_only must block download_and_verify_update");
        assert_eq!(dl_err, UpdateError::LocalOnly);
    }

    #[tokio::test]
    async fn disabled_kill_switch_blocks_check_and_download_when_not_local_only() {
        const {
            assert!(!UPDATES_ENABLED);
        }
        let err = check_for_update(false)
            .await
            .expect_err("disabled updater must not fetch");
        assert_eq!(err.code(), "updates_disabled");
        assert!(!err.retryable());

        let dummy_release = UpdateCheckResult {
            current_version: "0.1.0".into(),
            latest_tag: "v0.1.1".into(),
            newer: true,
            release_url: format!("{REPOSITORY_URL}/releases/tag/v0.1.1"),
            installer_available: true,
            installer: Some(ReleaseAsset {
                name: "Skarn-Setup-0.1.1.exe".into(),
                download_url: "http://127.0.0.1:9/setup.exe".into(),
                size: 16,
            }),
            checksum: Some(ReleaseAsset {
                name: "Skarn-Setup-0.1.1.exe.sha256".into(),
                download_url: "http://127.0.0.1:9/setup.exe.sha256".into(),
                size: 64,
            }),
        };
        let dl_err = download_and_verify_update(&dummy_release, false, &|_, _| {})
            .await
            .expect_err("disabled updater must not download");
        assert_eq!(dl_err.code(), "updates_disabled");
    }

    #[cfg(windows)]
    #[test]
    fn unsigned_or_missing_installer_is_rejected() {
        let missing = update_dir().join("skarn-gpui-nonexistent-sig-test.exe");
        assert!(verify_authenticode(&missing).is_err());
        let unsigned =
            std::env::temp_dir().join(format!("skarn-gpui-unsigned-{}.exe", std::process::id()));
        std::fs::write(&unsigned, b"unsigned installer").expect("write temp unsigned");
        let res = verify_authenticode(&unsigned);
        let _ = std::fs::remove_file(&unsigned);
        assert!(res.is_err());
    }
}
