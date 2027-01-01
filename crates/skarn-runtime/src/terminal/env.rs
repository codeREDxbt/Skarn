#[cfg(unix)]
use std::path::Path;

// ---------------------------------------------------------------------------
// Environment allowlist.
// ---------------------------------------------------------------------------

/// Names a shell needs to run its startup path. Everything else is denied:
/// in particular the gateway key, which lives only in `skarn-settings`.
pub(crate) const ENV_ALLOWLIST: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "PATH",
    "PATHEXT",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERNAME",
    "USERDOMAIN",
    "COMPUTERNAME",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "OS",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "PSModulePath",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "LC_CTYPE",
    "LANG",
    "LC_ALL",
    "DISPLAY",
    "WAYLAND_DISPLAY",
];

/// Credential-shaped names are never copied, even if a future allowlist entry
/// is too broad. Matched case-insensitively against substrings.
pub(super) fn is_secret_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "API_KEY",
        "APIKEY",
        "ACCESS_KEY",
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "PRIVATE_KEY",
    ]
    .iter()
    .any(|marker| upper.contains(marker))
}

/// The environment one terminal child receives: allowlisted names from this
/// process plus a fixed terminal identity. No ambient inheritance.
pub(crate) fn allowed_environment() -> Vec<(String, String)> {
    let mut values = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for name in ENV_ALLOWLIST {
        if !seen.insert(name.to_ascii_uppercase()) || is_secret_env_name(name) {
            continue;
        }
        if let Some(value) = std::env::var_os(name) {
            if let Some(value) = value.to_str() {
                values.push(((*name).to_string(), value.to_string()));
            }
        }
    }
    values.push(("TERM".into(), "xterm-256color".into()));
    values.push(("COLORTERM".into(), "truecolor".into()));
    values.push(("TERM_PROGRAM".into(), "Skarn".into()));
    values
}

// ---------------------------------------------------------------------------
// Shell resolution.
// ---------------------------------------------------------------------------

/// The shell a new session starts, as `(wire name, executable)`.
pub(super) fn resolve_shell() -> (String, std::path::PathBuf) {
    #[cfg(windows)]
    {
        if let Some(pwsh) = find_pwsh() {
            return ("pwsh".into(), pwsh);
        }
        let root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .unwrap_or_else(|| "C:\\Windows".into());
        let powershell = std::path::Path::new(&root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if powershell.is_file() {
            return ("powershell".into(), powershell);
        }
        if let Some(comspec) = std::env::var_os("ComSpec") {
            let cmd = std::path::PathBuf::from(comspec);
            if cmd.is_file() {
                return ("cmd".into(), cmd);
            }
        }
        let cmd = std::path::Path::new(&root).join("System32").join("cmd.exe");
        if cmd.is_file() {
            return ("cmd".into(), cmd);
        }
        (
            "powershell".into(),
            std::path::PathBuf::from("powershell.exe"),
        )
    }
    #[cfg(unix)]
    {
        let shell_env = std::env::var("SHELL").ok();
        resolve_unix_shell_from(shell_env.as_deref())
    }
    #[cfg(not(any(windows, unix)))]
    {
        ("sh".into(), std::path::PathBuf::from("sh"))
    }
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(unix)]
pub(super) fn resolve_unix_shell_from(shell_env: Option<&str>) -> (String, std::path::PathBuf) {
    if let Some(raw) = shell_env.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = std::path::PathBuf::from(raw);
        if candidate.is_absolute() && is_executable_file(&candidate) {
            let label = candidate
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("sh")
                .to_string();
            return (label, candidate);
        }
    }
    for fallback in ["/bin/bash", "/bin/sh"] {
        let candidate = std::path::PathBuf::from(fallback);
        if is_executable_file(&candidate) {
            let label = candidate
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("sh")
                .to_string();
            return (label, candidate);
        }
    }
    ("sh".into(), std::path::PathBuf::from("/bin/sh"))
}

#[cfg(windows)]
fn find_pwsh() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path) {
            let candidate = directory.join("pwsh.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let program_files = std::env::var_os("ProgramFiles")?;
    for relative in ["PowerShell/7/pwsh.exe", "PowerShell/7-preview/pwsh.exe"] {
        let candidate = std::path::Path::new(&program_files).join(relative);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
