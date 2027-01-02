//! Platform detection, artifact selection, install outcomes, and updater error types.

use std::fmt;
use std::path::{Path, PathBuf};

use skarn_ai::updates::{ReleaseAsset, ReleaseInfo};

/// How the running Linux binary appears to have been installed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinuxInstallKind {
    Tarball,
    #[cfg(any(target_os = "linux", test))]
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

/// Locate an executable on `PATH` without invoking a shell.
#[cfg(any(target_os = "linux", test))]
pub(super) fn find_executable_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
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
pub(super) fn is_debian_family_text(os_release: &str) -> bool {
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
fn detect_linux_install_kind(exe_path: &Path) -> LinuxInstallKind {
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
            #[cfg(any(target_os = "linux", test))]
            LinuxInstallKind::Deb => info.linux_deb.clone(),
        },
        _ => None,
    }
}

pub(super) fn current_linux_install_kind() -> LinuxInstallKind {
    static CACHED: std::sync::OnceLock<LinuxInstallKind> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| {
        std::env::current_exe()
            .map(|p| detect_linux_install_kind(&p))
            .unwrap_or(LinuxInstallKind::Tarball)
    })
}

/// Outcome of applying a Minisign-verified update package.
#[derive(Clone, Debug, Eq, PartialEq)]
// The shared UI handles all outcomes, while each platform constructs only its own.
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
    // The shared UI handles launch failures even on Linux, where installers return Failed.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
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
