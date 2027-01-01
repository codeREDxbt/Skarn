//! Update check, staging, cryptographic verification, and platform installation routines.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use skarn_ai::updates::{
    download_installer_raw, fetch_bytes_asset_raw, parse_checksum, parse_sha256sums_entry,
    release_slug, verify_sha256sums_signature,
};

use super::platform::{InstallOutcome, UpdateError};
use super::release_notes::{evaluate_release_info, UpdateCheckResult};
use super::{
    CURRENT_VERSION, SKARN_RELEASE_MINISIGN_PUBKEY, UPDATES_DISABLED_MESSAGE, UPDATES_ENABLED,
};

fn updates_disabled_error() -> UpdateError {
    UpdateError::Disabled(UPDATES_DISABLED_MESSAGE.into())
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
            if super::REQUIRE_AUTHENTICODE {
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

/// Convert a completed `pkexec apt-get install` result into an install outcome.
#[cfg(any(target_os = "linux", test))]
pub(super) fn finish_deb_install_output(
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
        if let Some(pkexec) = super::platform::find_executable_in_path("pkexec") {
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
