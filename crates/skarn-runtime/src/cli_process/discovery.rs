use std::io;
use std::path::{Path, PathBuf};

/// Canonicalize `cwd` (when it exists on disk) and strip Windows `\\?\` /
/// `\\?\UNC\` verbatim prefixes so external runtimes accept it cleanly.
pub fn canonical_cwd_path(cwd: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    skarn_fs::strip_verbatim_path(&resolved)
}

/// Canonical display string for `cwd` without Windows verbatim `\\?\` prefixes.
pub fn canonical_cwd_string(cwd: &Path) -> String {
    let resolved = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    skarn_fs::display_path(&resolved)
}

/// Build user-local fallback paths for `agy` from explicit env roots (pure helper for tests).
pub fn agy_fallback_paths_for(
    local_app_data: Option<&Path>,
    user_profile: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        if let Some(dir) = local_app_data {
            paths.push(dir.join("agy").join("bin").join("agy.exe"));
        }
        if let Some(dir) = user_profile {
            paths.push(dir.join(".local").join("bin").join("agy.exe"));
        }
        let _ = home;
    }
    #[cfg(unix)]
    {
        let _ = (local_app_data, user_profile);
        if let Some(dir) = home {
            paths.push(dir.join(".local").join("bin").join("agy"));
        }
    }
    paths
}

/// User-local fallback paths for the unmodified Antigravity CLI (`agy`).
/// Checks only executable locations — never reads `~/.gemini` or credentials.
pub fn agy_fallback_paths() -> Vec<PathBuf> {
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let user_profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    agy_fallback_paths_for(
        local_app_data.as_deref(),
        user_profile.as_deref(),
        home.as_deref(),
    )
}

/// Build user-local fallback paths for standard external CLIs (`claude`, `codex`, `gemini`)
/// when GUI processes inherit a trimmed `PATH` (pure helper for tests).
/// Checks only executable/shim locations — never reads credential directories.
pub fn user_local_cli_fallback_paths_for(
    bin_name: &str,
    app_data: Option<&Path>,
    user_profile: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        if let Some(dir) = user_profile {
            paths.push(
                dir.join(".local")
                    .join("bin")
                    .join(format!("{bin_name}.exe")),
            );
        }
        if let Some(dir) = app_data {
            // Prefer native `.exe` before `.cmd` shim in `%APPDATA%\npm`.
            paths.push(dir.join("npm").join(format!("{bin_name}.exe")));
            paths.push(dir.join("npm").join(format!("{bin_name}.cmd")));
        }
        let _ = home;
    }
    #[cfg(unix)]
    {
        let _ = (app_data, user_profile);
        if let Some(dir) = home {
            paths.push(dir.join(".local").join("bin").join(bin_name));
            paths.push(dir.join(".npm-global").join("bin").join(bin_name));
        }
    }
    paths
}

/// User-local fallback paths for external CLI binaries (`claude`, `codex`, `gemini`).
pub fn user_local_cli_fallback_paths(bin_name: &str) -> Vec<PathBuf> {
    let app_data = std::env::var_os("APPDATA").map(PathBuf::from);
    let user_profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    user_local_cli_fallback_paths_for(
        bin_name,
        app_data.as_deref(),
        user_profile.as_deref(),
        home.as_deref(),
    )
}

/// Resolve a user-configured per-plane executable path override strictly.
/// Rejects empty or relative paths (no CWD-hijacking) and requires a runnable file.
pub fn resolve_override_executable(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return None;
    }
    is_runnable_file(&path).then_some(path)
}

/// Discover an executable on `PATH` followed by `extra_fallbacks`, without
/// executing any candidate binary.
pub fn find_executable(names: &[&str], extra_fallbacks: &[PathBuf]) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
        for name in names {
            if let Some(found) = find_name_in_dirs(name, &dirs) {
                return Some(found);
            }
        }
    }
    for candidate in extra_fallbacks {
        if is_runnable_file(candidate) {
            return Some(candidate.clone());
        }
    }
    None
}

/// Search candidate executables paired with their fixed default args, returning
/// the first discovered `(path, args)` pair.
pub fn find_executable_candidate<'a>(
    candidates: &[(&'a str, &'a [&'a str])],
    extra_fallbacks: &[PathBuf],
) -> Option<(PathBuf, Vec<String>)> {
    if let Some(path_var) = std::env::var_os("PATH") {
        let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
        for (name, args) in candidates {
            if let Some(found) = find_name_in_dirs(name, &dirs) {
                return Some((found, args.iter().map(|s| (*s).to_owned()).collect()));
            }
        }
    }
    // Fallbacks map to the primary candidate's arguments (e.g. `agy` -> `["acp"]`).
    if let Some((_, primary_args)) = candidates.first() {
        for candidate in extra_fallbacks {
            if is_runnable_file(candidate) {
                return Some((
                    candidate.clone(),
                    primary_args.iter().map(|s| (*s).to_owned()).collect(),
                ));
            }
        }
    }
    None
}

fn find_name_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let as_path = Path::new(name);
    if as_path.is_absolute() || name.contains(['/', '\\']) {
        return is_runnable_file(as_path).then(|| as_path.to_path_buf());
    }
    #[cfg(windows)]
    {
        let has_ext = as_path.extension().is_some();
        // Two passes: prefer native `.exe` anywhere on PATH before accepting a
        // `.cmd` / `.bat` shim, minimizing cmd.exe indirection.
        let extensions: &[&str] = if has_ext {
            &[""]
        } else {
            &[".exe", ".cmd", ".bat"]
        };
        for ext in extensions {
            let filename = if ext.is_empty() {
                name.to_owned()
            } else {
                format!("{name}{ext}")
            };
            for dir in dirs {
                let candidate = dir.join(&filename);
                if is_runnable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        for dir in dirs {
            let candidate = dir.join(name);
            if is_runnable_file(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

pub fn is_runnable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// Return `true` if `path` ends with `.cmd` or `.bat` (case-insensitive).
pub fn is_windows_batch_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// Validate a Windows batch shim path before passing it to `cmd.exe /d /v:off /s /c`.
pub fn validate_batch_shim_path(path: &Path) -> io::Result<()> {
    if !path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("batch shim does not exist: {}", path.display()),
        ));
    }
    let text = path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch shim path is not valid UTF-8",
        )
    })?;
    if text.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '"' | '%' | '!' | '^' | '&' | '|' | '<' | '>' | '(' | ')'
            )
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch shim path contains unsafe shell metacharacters",
        ));
    }
    Ok(())
}

/// Quote/escape one argument for `cmd.exe /d /v:off /s /c "<command>"`.
///
/// Rejects `\0`, `\r`, and `\n` because `cmd.exe` cannot safely pass newlines
/// in a command line (CVE-2024-24576 class). Rejects unescaped `%VAR%` expansion
/// when invoking a batch shim only if unsafe control characters appear; escapes
/// internal quotes and metacharacters using `cmd.exe` caret rules outside quotes
/// so user prompts cannot break out into chained commands.
pub fn escape_windows_cmd_arg(arg: &str) -> io::Result<String> {
    if arg.contains(['\0', '\r', '\n']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot pass newline or NUL characters through a Windows .cmd/.bat shim; \
             install the native executable instead",
        ));
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => {
                backslashes += 1;
                out.push('\\');
            }
            '"' => {
                // Double preceding backslashes for MSVC CRT parsing, then escape quote.
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                // Close quote context, emit literal caret-escaped quote, re-open quote context.
                out.push_str("\"^\"\"");
            }
            _ => {
                backslashes = 0;
                if matches!(ch, '%' | '!' | '^' | '&' | '|' | '<' | '>' | '(' | ')') {
                    // Close quote context, caret-escape metacharacter, re-open quote context.
                    out.push('"');
                    out.push('^');
                    out.push(ch);
                    out.push('"');
                } else {
                    out.push(ch);
                }
            }
        }
    }
    for _ in 0..backslashes {
        out.push('\\');
    }
    out.push('"');
    Ok(out)
}

/// Build the full `cmd.exe /d /v:off /s /c` payload for a verified Windows batch shim.
pub fn build_windows_batch_cmdline(shim: &Path, args: &[String]) -> io::Result<String> {
    validate_batch_shim_path(shim)?;
    let shim_str = shim.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch shim path is not valid UTF-8",
        )
    })?;
    let mut inner = String::with_capacity(shim_str.len() + 16);
    inner.push('"');
    inner.push_str(shim_str);
    inner.push('"');
    for arg in args {
        inner.push(' ');
        inner.push_str(&escape_windows_cmd_arg(arg)?);
    }
    Ok(format!("\"{inner}\""))
}
