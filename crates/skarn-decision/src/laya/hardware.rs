use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::types::{LayaError, LayaInstallProfile};
use super::LAYA_DIR_ENV;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LayaHardwareProbe {
    pub os: String,
    pub arch: String,
    pub logical_cpu_cores: usize,
    pub total_ram_bytes: u64,
    pub available_ram_bytes: u64,
    pub gpu_present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_name: Option<String>,
    pub free_disk_bytes: u64,
    pub laya_dir: String,
    pub recommended_profile: LayaInstallProfile,
}

impl LayaHardwareProbe {
    /// Recommend one of the 5 Laya setup profiles from measured hardware stats.
    pub fn recommend_profile(
        logical_cpu_cores: usize,
        total_ram_bytes: u64,
        available_ram_bytes: u64,
        gpu_present: bool,
        free_disk_bytes: u64,
    ) -> LayaInstallProfile {
        const MIN_DISK: u64 = 512 * 1024 * 1024;
        const MIN_RAM: u64 = 2 * 1024 * 1024 * 1024;
        const GPU_MIN_AVAIL_RAM: u64 = 4 * 1024 * 1024 * 1024;
        const REC_MIN_RAM: u64 = 8 * 1024 * 1024 * 1024;

        if (free_disk_bytes > 0 && free_disk_bytes < MIN_DISK)
            || (total_ram_bytes > 0 && total_ram_bytes < MIN_RAM)
        {
            return LayaInstallProfile::NotNow;
        }
        if gpu_present && (available_ram_bytes == 0 || available_ram_bytes >= GPU_MIN_AVAIL_RAM) {
            return LayaInstallProfile::GpuAccelerated;
        }
        if logical_cpu_cores >= 4 && (total_ram_bytes == 0 || total_ram_bytes >= REC_MIN_RAM) {
            return LayaInstallProfile::Recommended;
        }
        LayaInstallProfile::CpuOnly
    }

    /// Construct a hardware probe from explicit measurements (used by desktop host
    /// or deterministic tests without spawning shell strings).
    pub fn from_measurements(
        laya_dir: &Path,
        logical_cpu_cores: usize,
        total_ram_bytes: u64,
        available_ram_bytes: u64,
        gpu_name: Option<String>,
        free_disk_bytes: u64,
    ) -> Self {
        let gpu_present = gpu_name.as_deref().is_some_and(|n| !n.trim().is_empty());
        let recommended_profile = Self::recommend_profile(
            logical_cpu_cores,
            total_ram_bytes,
            available_ram_bytes,
            gpu_present,
            free_disk_bytes,
        );
        Self {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            logical_cpu_cores: logical_cpu_cores.max(1),
            total_ram_bytes,
            available_ram_bytes,
            gpu_present,
            gpu_name,
            free_disk_bytes,
            laya_dir: laya_dir.to_string_lossy().to_string(),
            recommended_profile,
        }
    }

    /// Baseline safe probe without spawning shell commands.
    pub fn probe_in(laya_dir: &Path) -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let (total_ram, avail_ram) =
            read_proc_meminfo().unwrap_or((8 * 1024 * 1024 * 1024, 4 * 1024 * 1024 * 1024));
        Self::from_measurements(
            laya_dir,
            cores,
            total_ram,
            avail_ram,
            None,
            16 * 1024 * 1024 * 1024,
        )
    }

    pub fn probe() -> Result<Self, LayaError> {
        let root = resolve_laya_root()?;
        Ok(Self::probe_in(&root))
    }
}

fn read_proc_meminfo() -> Option<(u64, u64)> {
    let raw = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb = None;
    let mut avail_kb = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        }
    }
    Some((total_kb.unwrap_or(0) * 1024, avail_kb.unwrap_or(0) * 1024))
}

/// Resolve the isolated Laya data directory:
/// `SKARN_LAYA_DIR` when set, else `%LOCALAPPDATA%\Skarn\laya` on Windows
/// (or `$XDG_DATA_HOME/skarn/laya` / `$HOME/.local/share/skarn/laya` elsewhere).
pub fn resolve_laya_root() -> Result<PathBuf, LayaError> {
    if let Ok(override_dir) = std::env::var(LAYA_DIR_ENV) {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA").ok_or_else(|| {
            LayaError::Io("LOCALAPPDATA is not set; cannot resolve Laya directory".to_owned())
        })?;
        Ok(PathBuf::from(local).join("Skarn").join("laya"))
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed).join("skarn").join("laya"));
            }
        }
        let home = std::env::var_os("HOME").ok_or_else(|| {
            LayaError::Io("HOME is not set; cannot resolve Laya directory".to_owned())
        })?;
        Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("skarn")
            .join("laya"))
    }
}
