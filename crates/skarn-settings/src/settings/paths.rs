//! Settings paths, workspace normalization, atomic writes, and legacy migration.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use skarn_core::SkarnError;

/// Directory under `%APPDATA%` (PLAN.md §7).
pub const CONFIG_DIR: &str = "skarn";

/// Legacy v0.1.0 directory under `%APPDATA%`, kept read-only after migration.
pub const LEGACY_CONFIG_DIR: &str = "selora-ide"; // skarn-v1-migration-compat

/// Marker written atomically to `%APPDATA%\skarn` once legacy settings are copied.
pub const MIGRATION_MARKER_FILE: &str = "migrated_from.json";

/// File name inside the settings directory.
pub const SETTINGS_FILE_NAME: &str = "settings.json";

/// Environment variable that overrides the settings directory. Intended for
/// tests and sandboxed shells, so neither has to touch the real `%APPDATA%`.
/// The parallel-safe API for tests is [`Settings::load_from`] /
/// [`Settings::save_to`], which take explicit paths.
pub const SETTINGS_DIR_ENV: &str = "SKARN_SETTINGS_DIR";

/// Legacy v0.1.0 settings directory override environment variable.
pub const LEGACY_SETTINGS_DIR_ENV: &str = "SELORA_SETTINGS_DIR"; // skarn-v1-migration-compat

/// Derive a clean human-readable folder basename for a workspace root path.
pub fn project_basename(path: &Path) -> String {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let rendered = path.to_string_lossy();
    let trimmed = rendered.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        rendered.into_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Canonicalize `path` when possible and strip any Windows `\\?\` verbatim prefix
/// and trailing path separators so persisted workspace trust entries remain clean
/// and portable across APIs.
pub fn normalize_workspace_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let stripped = strip_verbatim_cow(&raw);
    let trimmed = stripped.trim().trim_end_matches(['/', '\\']);
    #[cfg(windows)]
    {
        // Keep bare drive roots like `C:\` valid.
        if trimmed.len() == 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
        {
            return PathBuf::from(format!("{trimmed}\\"));
        }
        PathBuf::from(trimmed.replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        if trimmed.is_empty() && stripped.starts_with('/') {
            return PathBuf::from("/");
        }
        PathBuf::from(trimmed)
    }
}

fn strip_verbatim_cow(raw: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    if let Some(rest) = raw
        .strip_prefix(r"\\?\")
        .filter(|r| {
            r.len() >= 4
                && r.as_bytes()[..3].eq_ignore_ascii_case(b"unc")
                && r.as_bytes()[3] == b'\\'
        })
        .map(|r| &r[4..])
    {
        return Cow::Owned(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw
        .strip_prefix("//?/")
        .filter(|r| {
            r.len() >= 4
                && r.as_bytes()[..3].eq_ignore_ascii_case(b"unc")
                && r.as_bytes()[3] == b'/'
        })
        .map(|r| &r[4..])
    {
        return Cow::Owned(format!("//{rest}"));
    }
    if let Some(rest) = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
    {
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(raw)
}

pub(super) fn normalize_workspace_key(path: &Path) -> String {
    let norm = normalize_workspace_path(path);
    normalize_project_key(&norm.to_string_lossy())
}

pub(super) fn normalize_project_key(raw: &str) -> String {
    let stripped = strip_verbatim_cow(raw.trim());
    let trimmed = stripped.trim_end_matches(['/', '\\']);
    #[cfg(windows)]
    {
        trimmed.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        if trimmed.is_empty() && raw.trim().starts_with('/') {
            return "/".to_owned();
        }
        let mut out = String::with_capacity(trimmed.len());
        let mut prev_slash = false;
        for ch in trimmed.chars() {
            if ch == '/' {
                if !prev_slash {
                    out.push('/');
                    prev_slash = true;
                }
            } else {
                out.push(ch);
                prev_slash = false;
            }
        }
        out
    }
}

static ATOMIC_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Persist `bytes` to `path` atomically: create missing parent directories,
/// create a unique sibling temp file (`create_new`, PID+seq, mode `0o600` on
/// Unix), write and `sync_all`, drop the handle, rename onto `path` (with
/// bounded Windows sharing-violation retry), and `sync_all` the parent
/// directory on Unix. Temporary files are removed on any failure.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), SkarnError> {
    if path.file_name().is_none() {
        return Err(SkarnError::Config(
            "cannot atomically write a path without a file name".into(),
        ));
    }
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent)?;

    let pid = std::process::id();
    let (temp_path, mut file) = loop {
        let seq = ATOMIC_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".skarn-tmp-{pid}-{seq}"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(SkarnError::Io(err)),
        }
    };

    let write_res = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&temp_path);
        return Err(SkarnError::Io(err));
    }

    let mut attempt = 0u8;
    loop {
        match std::fs::rename(&temp_path, path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    let _ = std::fs::File::open(parent).and_then(|dir| dir.sync_all());
                }
                return Ok(());
            }
            Err(err) => {
                #[cfg(windows)]
                let retryable = matches!(err.raw_os_error(), Some(32) | Some(5));
                #[cfg(not(windows))]
                let retryable = false;
                if retryable && attempt < 3 {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10 * u64::from(attempt)));
                    continue;
                }
                let _ = std::fs::remove_file(&temp_path);
                return Err(SkarnError::Io(err));
            }
        }
    }
}

static WARNED_LEGACY_ENVS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashSet<&'static str>>,
> = std::sync::OnceLock::new();

fn warn_legacy_env_once(primary: &'static str, legacy: &'static str) {
    let set =
        WARNED_LEGACY_ENVS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let mut guard = set.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.insert(legacy) {
        eprintln!("[skarn-env] {legacy} is deprecated; use {primary} instead.");
    }
}

/// Pure env-var pair resolver (`primary` wins over `legacy`), parameterized for tests.
pub(super) fn resolve_env_pair(
    primary_val: Option<String>,
    legacy_val: Option<String>,
    primary_name: &'static str,
    legacy_name: &'static str,
) -> Option<(String, &'static str)> {
    if let Some(val) = primary_val.filter(|v| !v.trim().is_empty()) {
        return Some((val, primary_name));
    }
    if let Some(val) = legacy_val.filter(|v| !v.trim().is_empty()) {
        warn_legacy_env_once(primary_name, legacy_name);
        return Some((val, legacy_name));
    }
    None
}

/// Read `primary` env var, falling back to `legacy` with a deduplicated deprecation warning.
pub fn env_var_with_legacy_fallback(primary: &'static str, legacy: &'static str) -> Option<String> {
    env_var_with_legacy_source(primary, legacy).map(|(val, _)| val)
}

/// Read `primary` or `legacy` env var, returning `(value, var_name)`.
pub fn env_var_with_legacy_source(
    primary: &'static str,
    legacy: &'static str,
) -> Option<(String, &'static str)> {
    resolve_env_pair(
        std::env::var(primary).ok(),
        std::env::var(legacy).ok(),
        primary,
        legacy,
    )
}

fn copy_dir_no_overwrite(src: &Path, dst: &Path) -> Result<(), SkarnError> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_no_overwrite(&src_path, &dst_path)?;
        } else if file_type.is_file() && !dst_path.exists() {
            let bytes = std::fs::read(&src_path)?;
            write_atomic(&dst_path, &bytes)?;
        }
    }
    Ok(())
}

/// Copy `old_dir` (`%APPDATA%\selora-ide`) into `new_dir` (`%APPDATA%\skarn`) once, // skarn-v1-migration-compat
/// without overwriting any pre-existing files in `new_dir`, and write `migrated_from.json`.
pub fn migrate_legacy_settings_dir(old_dir: &Path, new_dir: &Path) -> Result<bool, SkarnError> {
    if !old_dir.is_dir() {
        return Ok(false);
    }
    if new_dir.join(MIGRATION_MARKER_FILE).exists() || new_dir.join(SETTINGS_FILE_NAME).exists() {
        return Ok(false);
    }
    copy_dir_no_overwrite(old_dir, new_dir)?;
    let migrated_at_unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let marker = serde_json::json!({
        "migrated_from": "selora-ide", // skarn-v1-migration-compat
        "migrated_at_unix_secs": migrated_at_unix_secs,
    });
    let bytes = serde_json::to_vec_pretty(&marker)
        .map_err(|e| SkarnError::Config(format!("failed to serialize migration marker: {e}")))?;
    write_atomic(&new_dir.join(MIGRATION_MARKER_FILE), &bytes)?;
    Ok(true)
}

/// Pure resolution of the settings directory, parameterized for tests (env
/// vars are process-global and tests run in parallel threads, so the pure
/// form takes both inputs explicitly).
#[cfg(any(windows, test))]
pub(super) fn settings_dir_from(
    override_dir: Option<String>,
    appdata: Option<String>,
) -> Result<PathBuf, SkarnError> {
    // Test / embedding override wins over %APPDATA%.
    if let Some(dir) = override_dir.filter(|v| !v.trim().is_empty()) {
        return Ok(PathBuf::from(dir.trim()));
    }
    appdata
        .filter(|v| !v.trim().is_empty())
        .map(|base| Path::new(base.trim()).join(CONFIG_DIR))
        .ok_or_else(|| {
            SkarnError::Config(format!(
                "the APPDATA environment variable is not set; cannot locate the {CONFIG_DIR} settings directory"
            ))
        })
}

/// Pure XDG config directory resolver for non-Windows hosts (parameterized for tests).
#[cfg(any(not(windows), test))]
pub(super) fn settings_dir_from_xdg(
    override_dir: Option<String>,
    xdg_config_home: Option<String>,
    home: Option<String>,
) -> Result<PathBuf, SkarnError> {
    if let Some(dir) = override_dir.filter(|v| !v.trim().is_empty()) {
        return Ok(PathBuf::from(dir.trim()));
    }
    if let Some(xdg) = xdg_config_home.filter(|v| !v.trim().is_empty()) {
        return Ok(Path::new(xdg.trim()).join(CONFIG_DIR));
    }
    if let Some(home) = home.filter(|v| !v.trim().is_empty()) {
        return Ok(Path::new(home.trim()).join(".config").join(CONFIG_DIR));
    }
    Err(SkarnError::Config(format!(
        "neither XDG_CONFIG_HOME nor HOME is set; cannot locate the {CONFIG_DIR} settings directory"
    )))
}

/// Returns `%APPDATA%\selora-ide` (Windows) or `$XDG_CONFIG_HOME/selora-ide` / // skarn-v1-migration-compat
/// `$HOME/.config/selora-ide` (non-Windows) only when no env override is active. // skarn-v1-migration-compat
pub fn legacy_settings_dir_if_active() -> Option<PathBuf> {
    if env_var_with_legacy_fallback(SETTINGS_DIR_ENV, LEGACY_SETTINGS_DIR_ENV).is_some() {
        return None;
    }
    #[cfg(windows)]
    {
        std::env::var("APPDATA")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|base| Path::new(&base).join(LEGACY_CONFIG_DIR))
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Some(Path::new(trimmed).join(LEGACY_CONFIG_DIR));
            }
        }
        std::env::var("HOME")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|home| {
                Path::new(home.trim())
                    .join(".config")
                    .join(LEGACY_CONFIG_DIR)
            })
    }
}

pub(super) fn settings_dir() -> Result<PathBuf, SkarnError> {
    static MIGRATED_ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    let override_dir = env_var_with_legacy_fallback(SETTINGS_DIR_ENV, LEGACY_SETTINGS_DIR_ENV);
    #[cfg(windows)]
    let (dir, old_dir) = {
        let appdata = std::env::var("APPDATA").ok();
        let dir = settings_dir_from(override_dir.clone(), appdata.clone())?;
        let old = appdata
            .filter(|v| !v.trim().is_empty())
            .map(|base| Path::new(&base).join(LEGACY_CONFIG_DIR));
        (dir, old)
    };
    #[cfg(not(windows))]
    let (dir, old_dir) = {
        let xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let home = std::env::var("HOME").ok();
        let dir = settings_dir_from_xdg(override_dir.clone(), xdg.clone(), home.clone())?;
        let old = xdg
            .filter(|v| !v.trim().is_empty())
            .map(|base| Path::new(base.trim()).join(LEGACY_CONFIG_DIR))
            .or_else(|| {
                home.filter(|v| !v.trim().is_empty()).map(|base| {
                    Path::new(base.trim())
                        .join(".config")
                        .join(LEGACY_CONFIG_DIR)
                })
            });
        (dir, old)
    };
    if override_dir.is_none() {
        if let Some(old_dir) = old_dir {
            MIGRATED_ONCE.get_or_init(|| {
                if let Err(err) = migrate_legacy_settings_dir(&old_dir, &dir) {
                    eprintln!("[skarn-settings] legacy settings migration failed: {err}");
                }
            });
        }
    }
    Ok(dir)
}
