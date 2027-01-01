pub(crate) const UPDATES_CHECKING_DETAIL: &str =
    "Checking GitHub Releases for a newer version of Skarn.";
pub(crate) const UPDATES_PAUSED_TITLE: &str = "Updates paused";
pub(crate) const UPDATES_SUBTITLE: &str =
    "Verify SHA-256 checksums before launching Windows installers from GitHub Releases.";
pub(crate) const UPDATES_AUTO_CHECK_DESC: &str =
    "Notify when a newer version is published on GitHub Releases. Skipped in Local-only mode.";
#[cfg(target_os = "windows")]
pub(crate) const SETTINGS_PROVIDERS_KEY_NOTE: &str =
    "Bring your own key. Keys stay in Windows Credential Manager.";
#[cfg(target_os = "linux")]
pub(crate) const SETTINGS_PROVIDERS_KEY_NOTE: &str =
    "Bring your own key. Keys stay in Linux Secret Service (OS keyring).";
#[cfg(target_os = "macos")]
pub(crate) const SETTINGS_PROVIDERS_KEY_NOTE: &str =
    "Bring your own key. Keys stay in macOS Keychain.";
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub(crate) const SETTINGS_PROVIDERS_KEY_NOTE: &str =
    "Bring your own key. Keys stay in your OS keyring.";
pub(crate) const SETTINGS_CODING_PLANES_NOTE: &str =
    "External coding agent CLIs run unmodified with their own credentials.";
pub(crate) const SETTINGS_CLI_UPDATES_NOTE: &str =
    "Check and update installed coding plane CLIs using their official installers.";
