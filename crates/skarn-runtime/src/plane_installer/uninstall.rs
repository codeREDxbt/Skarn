use std::path::{Path, PathBuf};

use skarn_protocol::PlaneId;

use super::paths::{
    bin_name_for_plane, detect_npm_prefix_root, is_inside_custom_install_root,
    npm_package_for_plane, plane_install_subdir,
};

/// Concrete removal plan for an installed external coding plane CLI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UninstallTarget {
    /// Remove a dedicated per-plane directory recursively (`<root>/<plane>` or dedicated npm `--prefix`).
    RemoveDirectory(PathBuf),
    /// Remove only the standalone executable (and its empty plane-specific parent dir if safe).
    RemoveExecutable {
        exe: PathBuf,
        prune_empty_parent: Option<PathBuf>,
    },
    /// Remove a globally installed npm package via bounded `npm uninstall -g <pkg>`.
    GlobalNpmPackage { npm: PathBuf, package_name: String },
}

impl UninstallTarget {
    /// Human-readable target shown in the Settings confirmation strip.
    pub fn describe(&self) -> String {
        match self {
            Self::RemoveDirectory(dir) => skarn_fs::display_path(dir),
            Self::RemoveExecutable { exe, .. } => skarn_fs::display_path(exe),
            Self::GlobalNpmPackage { package_name, .. } => format!("npm package {package_name}"),
        }
    }
}

fn normalized_cmp_path(path: &Path) -> String {
    let stripped = skarn_fs::strip_verbatim_path(path);
    let s = stripped
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned();
    #[cfg(windows)]
    {
        s.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

fn is_drive_or_fs_root(path: &Path) -> bool {
    let clean = skarn_fs::strip_verbatim_path(path);
    if clean.parent().is_none() {
        return true;
    }
    let norm = normalized_cmp_path(&clean);
    if norm.is_empty() || norm == "/" {
        return true;
    }
    // Windows drive root (`C:` / `X:` after stripping trailing `/`).
    let bytes = norm.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn protected_system_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for var in [
        "USERPROFILE",
        "HOME",
        "LOCALAPPDATA",
        "APPDATA",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "WINDIR",
        "SystemRoot",
    ] {
        if let Some(val) = std::env::var_os(var) {
            let p = PathBuf::from(val);
            if p.is_absolute() {
                roots.push(p.clone());
                match var {
                    "LOCALAPPDATA" => {
                        roots.push(p.join("Programs"));
                    }
                    "APPDATA" => {
                        roots.push(p.join("npm"));
                        roots.push(p.join("npm").join("node_modules"));
                    }
                    "USERPROFILE" | "HOME" => {
                        roots.push(p.join(".local"));
                        roots.push(p.join(".local").join("bin"));
                        roots.push(p.join(".npm-global"));
                        roots.push(p.join(".npm-global").join("bin"));
                    }
                    _ => {}
                }
            }
        }
    }
    for fixed in [
        r"C:\Windows",
        r"C:\Program Files",
        r"C:\Program Files (x86)",
        "/bin",
        "/sbin",
        "/usr",
        "/usr/bin",
        "/usr/sbin",
        "/usr/local",
        "/usr/local/bin",
        "/usr/local/lib",
        "/opt",
        "/lib",
        "/etc",
        "/var",
        "/home",
        "/Users",
        "/Applications",
        "/root",
    ] {
        roots.push(PathBuf::from(fixed));
    }
    roots
}

fn has_parent_dir_traversal(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// Strictly validate that `dir` is safe to remove recursively as a dedicated per-plane install directory.
/// Refuses drive roots, home directories, `%LOCALAPPDATA%`, `%APPDATA%`, `Program Files`,
/// `Windows`, `/usr`, `/usr/local`, `/bin`, `~/.local/bin`, shared `npm`/`tools` parents, and `..` paths.
pub fn validate_safe_uninstall_dir(dir: &Path) -> Result<PathBuf, String> {
    if !dir.is_absolute() || has_parent_dir_traversal(dir) {
        return Err("Refusing to remove non-absolute or traversal path.".to_owned());
    }
    let clean = skarn_fs::strip_verbatim_path(dir);
    let candidate = if clean.exists() {
        std::fs::canonicalize(&clean)
            .map(|c| skarn_fs::strip_verbatim_path(&c))
            .unwrap_or(clean)
    } else {
        clean
    };
    if is_drive_or_fs_root(&candidate) {
        return Err("Refusing to remove a drive or filesystem root.".to_owned());
    }
    let norm = normalized_cmp_path(&candidate);
    for protected in protected_system_roots() {
        if norm == normalized_cmp_path(&protected) {
            return Err(format!(
                "Refusing to remove protected system or user directory {}.",
                skarn_fs::display_path(&candidate)
            ));
        }
    }
    let leaf = candidate
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if matches!(
        leaf.as_str(),
        "" | "bin"
            | "sbin"
            | "lib"
            | "npm"
            | "node_modules"
            | ".bin"
            | ".local"
            | ".npm-global"
            | "tools"
            | "programs"
            | "skarn"
            | "skarn-tools"
    ) {
        return Err(format!(
            "Refusing to remove shared directory {}.",
            skarn_fs::display_path(&candidate)
        ));
    }
    Ok(candidate)
}

pub(super) fn validate_safe_uninstall_file(exe: &Path) -> Result<PathBuf, String> {
    if !exe.is_absolute() || has_parent_dir_traversal(exe) {
        return Err("Refusing to remove non-absolute or traversal executable path.".to_owned());
    }
    let clean = skarn_fs::strip_verbatim_path(exe);
    if is_drive_or_fs_root(&clean) {
        return Err("Refusing to remove a root path.".to_owned());
    }
    if clean.is_dir() {
        return Err("Expected an executable file, found a directory.".to_owned());
    }
    let norm = normalized_cmp_path(&clean);
    for sys_prefix in [
        "c:/windows/",
        "c:/program files/",
        "c:/program files (x86)/",
        "/bin/",
        "/sbin/",
        "/usr/bin/",
        "/usr/sbin/",
    ] {
        if norm.starts_with(sys_prefix) {
            return Err(format!(
                "Refusing to remove system executable {}.",
                skarn_fs::display_path(&clean)
            ));
        }
    }
    Ok(clean)
}

fn is_plane_specific_leaf(dir: &Path, plane_id: &PlaneId) -> bool {
    let Some(bin) = bin_name_for_plane(plane_id) else {
        return false;
    };
    let leaf = dir
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    leaf == bin || leaf == format!("{bin}-cli")
}

/// Build the strictly validated [`UninstallTarget`] for removing `plane_id`'s local CLI.
pub fn plan_plane_uninstall(
    plane_id: &PlaneId,
    resolved_exe: &Path,
    custom_install_root: Option<&Path>,
    npm_path: Option<PathBuf>,
) -> Result<UninstallTarget, String> {
    let Some(bin_name) = bin_name_for_plane(plane_id) else {
        return Err("Uninstall is only supported for external coding planes.".to_owned());
    };
    let clean_exe = skarn_fs::strip_verbatim_path(resolved_exe);

    // 1. npm-managed install: dedicated per-plane `--prefix` vs shared global npm prefix.
    if let Some(pkg) = npm_package_for_plane(plane_id) {
        if let Some(prefix) = detect_npm_prefix_root(&clean_exe, pkg) {
            let norm_exe = normalized_cmp_path(&clean_exe);
            let is_local_bin_layout = norm_exe.contains("/node_modules/.bin/");
            if is_local_bin_layout
                && is_plane_specific_leaf(&prefix, plane_id)
                && validate_safe_uninstall_dir(&prefix).is_ok()
            {
                let safe_dir = validate_safe_uninstall_dir(&prefix)?;
                return Ok(UninstallTarget::RemoveDirectory(safe_dir));
            }
            let Some(npm) = npm_path else {
                return Err(format!(
                    "Node.js / npm is required to uninstall global package {pkg}."
                ));
            };
            return Ok(UninstallTarget::GlobalNpmPackage {
                npm,
                package_name: pkg.to_owned(),
            });
        }
    }

    // 2. Skarn-managed custom install directory (`<custom_install_root>/<plane>`).
    if is_inside_custom_install_root(&clean_exe, custom_install_root, plane_id) {
        if let Some(root) = custom_install_root {
            if let Some(subdir) = plane_install_subdir(plane_id, root) {
                let safe_dir = validate_safe_uninstall_dir(&subdir)?;
                return Ok(UninstallTarget::RemoveDirectory(safe_dir));
            }
        }
    }

    // 3. Standalone vendor binary (never delete a shared `bin/` parent).
    let safe_exe = validate_safe_uninstall_file(&clean_exe)?;
    let exe_stem = safe_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if exe_stem != bin_name {
        return Err(format!(
            "Refusing to remove unexpected binary name {}.",
            skarn_fs::display_path(&safe_exe)
        ));
    }
    let prune_empty_parent = safe_exe.parent().and_then(|parent| {
        (is_plane_specific_leaf(parent, plane_id) && validate_safe_uninstall_dir(parent).is_ok())
            .then(|| parent.to_path_buf())
    });
    Ok(UninstallTarget::RemoveExecutable {
        exe: safe_exe,
        prune_empty_parent,
    })
}
