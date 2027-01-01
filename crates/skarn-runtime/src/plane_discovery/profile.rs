use std::io;
use std::path::{Path, PathBuf};

/// Environment variables forcing `agy` to store and read tokens strictly inside
/// Skarn's isolated profile directory instead of Windows Credential Manager / OS keychain.
pub const AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
pub const AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV: &str = "AGY_ACP_FORCE_FILE_TOKEN_STORAGE";
pub const AGY_ACP_FORCE_FILE_STORAGE_ENV: &str = "AGY_ACP_FORCE_FILE_STORAGE";
pub const AGY_CLI_DISABLE_AUTO_UPDATE_ENV: &str = "AGY_CLI_DISABLE_AUTO_UPDATE";
pub const GEMINI_HOME_ENV: &str = "GEMINI_HOME";
pub const HOME_ENV: &str = "HOME";
pub const USERPROFILE_ENV: &str = "USERPROFILE";

/// Relative subdirectory name passed to `agy acp --app-data-dir` so Go's
/// `filepath.Join(geminiDir, appDataDir)` resolves cleanly to `<root>/app-data`
/// on Windows instead of producing malformed `<geminiDir>\C:\...` paths.
pub const AGY_ACP_APP_DATA_SUBDIR: &str = "app-data";

/// Relative subdirectory under `<skarn_app_data>/profiles/antigravity` used as a
/// synthetic `HOME`/`USERPROFILE` for isolated `agy usage --json` queries.
pub const AGY_USAGE_HOME_SUBDIR: &str = "usage-home";

/// Source token filename written by `agy acp --login` inside `app-data` and
/// expected under `<usage-home>/.gemini/antigravity-cli/`.
pub const AGY_OAUTH_TOKEN_FILE: &str = "antigravity-oauth-token";

/// Tiny non-secret metadata stamp recording source length and mtime nanos to avoid
/// redundant byte copies and token-refresh thrashing.
pub const AGY_USAGE_SOURCE_STAMP_FILE: &str = ".source-stamp";

/// Canonical Skarn-managed isolated Antigravity profile directories.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AntigravityProfilePaths {
    pub root: PathBuf,
    pub gemini_home: PathBuf,
    pub app_data_dir: PathBuf,
    pub usage_home: PathBuf,
}

/// Derive Skarn's isolated Antigravity profile directory layout under `skarn_app_data_dir`.
/// Strips any Windows verbatim (`\\?\`) prefix so downstream Go CLIs and shells receive clean paths.
pub fn antigravity_profile_paths(skarn_app_data_dir: &Path) -> AntigravityProfilePaths {
    let base = skarn_fs::strip_verbatim_path(skarn_app_data_dir);
    let root = base.join("profiles").join("antigravity");
    let gemini_home = root.join("gemini");
    let app_data_dir = root.join(AGY_ACP_APP_DATA_SUBDIR);
    let usage_home = root.join(AGY_USAGE_HOME_SUBDIR);
    AntigravityProfilePaths {
        root,
        gemini_home,
        app_data_dir,
        usage_home,
    }
}

fn set_owner_only_dir_perms(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

fn set_owner_only_file_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Source token path managed by `agy acp --login` inside Skarn's isolated profile.
/// Never read, log, or parse the contents of this file.
pub fn antigravity_source_token_path(paths: &AntigravityProfilePaths) -> PathBuf {
    paths.app_data_dir.join(AGY_OAUTH_TOKEN_FILE)
}

/// Target token path inside Skarn's isolated `usage-home` bridge directory.
pub fn antigravity_usage_home_token_path(paths: &AntigravityProfilePaths) -> PathBuf {
    paths
        .usage_home
        .join(".gemini")
        .join("antigravity-cli")
        .join(AGY_OAUTH_TOKEN_FILE)
}

/// Path to the non-secret source metadata fingerprint stored inside `usage-home`.
pub fn antigravity_usage_home_stamp_path(paths: &AntigravityProfilePaths) -> PathBuf {
    paths.usage_home.join(AGY_USAGE_SOURCE_STAMP_FILE)
}

fn source_metadata_fingerprint(meta: &std::fs::Metadata) -> String {
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}:{}\n", meta.len(), mtime_nanos)
}

/// Return the current source token metadata fingerprint (`len:mtime_nanos`) without
/// opening or reading the token file contents.
pub fn antigravity_source_token_fingerprint(paths: &AntigravityProfilePaths) -> Option<String> {
    let meta = std::fs::metadata(antigravity_source_token_path(paths)).ok()?;
    meta.is_file().then(|| source_metadata_fingerprint(&meta))
}

/// Synchronize `<profile>/app-data/antigravity-oauth-token` to
/// `<usage-home>/.gemini/antigravity-cli/antigravity-oauth-token` via raw byte copy
/// gated by a source-metadata fingerprint (file length + modified nanos).
///
/// - Never reads, parses, or logs token file contents.
/// - Never writes back to `app-data/antigravity-oauth-token`.
/// - Removes any stale copy and stamp in `usage-home` when the source token is absent
///   and returns `Ok(false)`.
/// - Skips re-copying when the source metadata fingerprint matches `<usage-home>/.source-stamp`
///   and the target file already exists (unless `force_resync` is `true`).
pub fn sync_antigravity_usage_home(
    paths: &AntigravityProfilePaths,
    force_resync: bool,
) -> io::Result<bool> {
    let source = antigravity_source_token_path(paths);
    let target = antigravity_usage_home_token_path(paths);
    let stamp = antigravity_usage_home_stamp_path(paths);

    let meta = match std::fs::metadata(&source) {
        Ok(m) if m.is_file() => m,
        Ok(_) => {
            remove_file_if_exists(&target)?;
            remove_file_if_exists(&stamp)?;
            return Ok(false);
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            remove_file_if_exists(&target)?;
            remove_file_if_exists(&stamp)?;
            return Ok(false);
        }
        Err(err) => return Err(err),
    };

    let fingerprint = source_metadata_fingerprint(&meta);
    if !force_resync
        && target.is_file()
        && std::fs::read_to_string(&stamp).ok().as_deref() == Some(fingerprint.as_str())
    {
        return Ok(true);
    }

    let gemini_dir = paths.usage_home.join(".gemini");
    let target_dir = gemini_dir.join("antigravity-cli");
    for dir in [&paths.usage_home, &gemini_dir, &target_dir] {
        std::fs::create_dir_all(dir)?;
        set_owner_only_dir_perms(dir);
    }

    std::fs::copy(&source, &target)?;
    set_owner_only_file_perms(&target);
    std::fs::write(&stamp, &fingerprint)?;
    set_owner_only_file_perms(&stamp);
    Ok(true)
}

/// Remove the `usage-home` bridge directory (stale token copy and metadata stamp).
pub fn clear_antigravity_usage_home(paths: &AntigravityProfilePaths) -> io::Result<()> {
    remove_file_if_exists(&antigravity_usage_home_token_path(paths))?;
    remove_file_if_exists(&antigravity_usage_home_stamp_path(paths))?;
    match std::fs::remove_dir_all(&paths.usage_home) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Ensure Skarn's isolated Antigravity profile directories exist with owner-only
/// permissions (`0o700`) on Unix.
pub fn ensure_antigravity_profile_dirs(paths: &AntigravityProfilePaths) -> io::Result<()> {
    for dir in [
        &paths.root,
        &paths.gemini_home,
        &paths.app_data_dir,
        &paths.usage_home,
    ] {
        std::fs::create_dir_all(dir)?;
        set_owner_only_dir_perms(dir);
    }
    Ok(())
}

/// Canonical isolated environment pairs injected into every `agy usage --json` probe.
pub fn antigravity_usage_home_env(paths: &AntigravityProfilePaths) -> Vec<(String, String)> {
    let usage_home = skarn_fs::display_path(&paths.usage_home);
    vec![
        (
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned(),
        ),
        (
            AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned(),
        ),
        (
            AGY_CLI_DISABLE_AUTO_UPDATE_ENV.to_owned(),
            "true".to_owned(),
        ),
        (HOME_ENV.to_owned(), usage_home.clone()),
        (USERPROFILE_ENV.to_owned(), usage_home),
    ]
}

/// Canonical isolated environment pairs injected into every `agy` subprocess Skarn launches.
pub fn antigravity_isolated_env(paths: &AntigravityProfilePaths) -> Vec<(String, String)> {
    let gemini = skarn_fs::display_path(&paths.gemini_home);
    vec![
        (
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned(),
        ),
        (
            AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned(),
        ),
        (AGY_ACP_FORCE_FILE_STORAGE_ENV.to_owned(), "1".to_owned()),
        (GEMINI_HOME_ENV.to_owned(), gemini),
    ]
}

/// Consistent `--gemini-dir` / `--app-data-dir` argv pair passed to every `agy acp` invocation.
///
/// Uses `paths.root` as `--gemini-dir` and the relative subdirectory name [`AGY_ACP_APP_DATA_SUBDIR`]
/// (`"app-data"`) as `--app-data-dir` because `agy acp` joins the two paths internally for logs
/// and runtime state (`<root>/app-data`).
pub fn antigravity_acp_profile_args(paths: &AntigravityProfilePaths) -> Vec<String> {
    vec![
        "--gemini-dir".to_owned(),
        skarn_fs::display_path(&paths.root),
        "--app-data-dir".to_owned(),
        AGY_ACP_APP_DATA_SUBDIR.to_owned(),
    ]
}

/// Merge `overrides` onto `base`, letting later entries override matching keys cleanly.
pub fn merge_env_overrides(
    mut base: Vec<(String, String)>,
    overrides: &[(String, String)],
) -> Vec<(String, String)> {
    for (k, v) in overrides {
        if let Some(existing) = base.iter_mut().find(|(ek, _)| ek == k) {
            existing.1 = v.clone();
        } else {
            base.push((k.clone(), v.clone()));
        }
    }
    base
}
