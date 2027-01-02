mod api_key;
mod bootstrap;
mod decision_helpers;
mod dispatch;
mod dispatch_decisions;
mod dispatch_workspace;
mod event_log;
mod hot_exit_state;
mod layout_lifecycle;
mod lifecycle;
mod planes;
mod session_ops;
mod settings_helpers;
mod settings_update;
mod workflow_history;
mod workflow_runtime;
mod workflow_stream;
mod workspace_ops;

#[cfg(test)]
mod tests;

pub use event_log::EventLog;
pub(crate) use layout_lifecycle::LayoutStore;
pub(crate) use workflow_stream::WorkflowHostFactory;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64},
        Arc, Mutex,
    },
};

use skarn_protocol::{
    LayaSelfTestReportDto, LayoutDto, ProtocolErrorDto, RecentProjectDto, RequestId,
    SettingsViewDto, WorkspaceId,
};

use crate::agents_preferences::AgentPreferencesState;
use crate::lsp_bridge::LspBridge;
use crate::sessions::SessionEngine;
use crate::workspace::Workspace;
use hot_exit_state::{HotExitDigest, HotExitWriter};
use workflow_stream::ActiveRun;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppSurface {
    Editor,
    Agents,
}

impl AppSurface {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Agents => "agents",
        }
    }

    pub fn from_persisted(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("agents") {
            Self::Agents
        } else {
            Self::Editor
        }
    }
}

/// Shell-provided platform capabilities (native UI dialogs, window focus,
/// system tray, external URL opener, native browser preview).
///
/// `crates/skarn-runtime` remains completely decoupled from Tauri, GPUI, or
/// any UI toolkit by routing shell-specific capabilities through this trait.
pub trait HostPlatformServices: Send + Sync {
    /// Open an already-validated external URL in the OS default browser.
    fn open_external_url(&self, _url: &str) -> Result<(), ProtocolErrorDto> {
        Ok(())
    }

    /// Reveal a file or directory in the OS file manager.
    fn reveal_in_file_explorer(&self, path: &std::path::Path) -> Result<(), ProtocolErrorDto> {
        default_reveal_in_file_explorer(path)
    }

    /// Show or hide the OS system tray icon.
    fn sync_tray_icon(&self, _enabled: bool) -> Result<(), ProtocolErrorDto> {
        Ok(())
    }

    /// Create or focus the main editor surface/window.
    fn ensure_editor_window(&self) -> Result<(), ProtocolErrorDto> {
        Ok(())
    }

    /// Open a native folder picker dialog.
    fn pick_folder(&self) -> Result<Option<PathBuf>, ProtocolErrorDto> {
        Err(ProtocolErrorDto {
            code: "unsupported_platform_service".into(),
            message: "Native folder picker is not registered in this host.".into(),
            retryable: false,
            ..Default::default()
        })
    }

    /// Open a native browser preview window for a local/preview URL.
    fn open_browser_preview(&self, _url: &str) -> Result<(), ProtocolErrorDto> {
        Err(ProtocolErrorDto {
            code: "unsupported_platform_service".into(),
            message: "Native browser preview is not registered in this host.".into(),
            retryable: false,
            ..Default::default()
        })
    }
}

/// Default no-op host platform services for headless or unit-test runtimes.
#[derive(Debug, Default)]
pub struct NoopHostPlatformServices;

impl HostPlatformServices for NoopHostPlatformServices {}

/// The `reveal_failed` wire error for a file-manager launch that did not start.
fn reveal_failed(cause: std::io::Error) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "reveal_failed".into(),
        message: format!("Could not open the file manager: {cause}"),
        retryable: true,
        ..Default::default()
    }
}

/// Select `path` in the platform file manager. Windows uses explorer.exe
/// `/select,`; macOS uses Finder's `open -R`; other Unix opens the parent
/// folder.
pub fn default_reveal_in_file_explorer(path: &std::path::Path) -> Result<(), ProtocolErrorDto> {
    #[cfg(target_os = "windows")]
    {
        let mut command = skarn_core::hidden_std_command("explorer.exe");
        if path.is_dir() {
            command.arg(path);
        } else {
            command.arg(format!("/select,{}", path.display()));
        }
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(reveal_failed)?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(reveal_failed)?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if path.is_dir() {
            path
        } else {
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(path)
        };
        std::process::Command::new("xdg-open")
            .arg(target)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(reveal_failed)?;
    }
    Ok(())
}

/// The stable id for a workspace root: `ws_` + FNV-1a of the canonical path,
/// so a restart re-attaches to the same identity (and the frontend's envelope
/// context keeps matching).
pub fn workspace_id_for(root: &std::path::Path) -> WorkspaceId {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in root.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    WorkspaceId::new(format!("ws_{hash:016x}")).expect("hex id is valid")
}

/// What the user chose in the native close prompt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseChoice {
    Save,
    Discard,
    Cancel,
}

/// The result of the testable close seam. `Close` means the window may close;
/// every other variant must call `api.prevent_close()`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CloseOutcome {
    /// All unsaved edits were saved (or there were none), or the user chose
    /// discard. `saved` counts the buffers written by this close.
    Close { saved: usize },
    /// The user cancelled; nothing was written and the window stays open.
    Stay,
    /// A save failed; the window stays open and the message is shown to the
    /// user. Earlier buffers in `saved` may already on disk.
    SaveFailed { saved: usize, message: String },
}

#[derive(Clone)]
pub struct SkarnRuntime {
    log: Arc<EventLog>,
    /// The last persisted view. Behind a lock because `dispatch` takes `&self`
    /// while an accepted `SettingsUpdate` must change what the next bootstrap
    /// (and its event) reports.
    settings: Arc<Mutex<SettingsViewDto>>,
    /// Ã‚Â§2.4: the authoritative in-memory layout, seeded at startup from
    /// settings (Ã‚Â§4) and mutated only by accepted `ToggleSurface` /
    /// `ResizeRegion` commands. The frontend applies changes only from the
    /// `WorkspaceLayoutChanged` event.
    layout: Arc<Mutex<LayoutDto>>,
    /// The persistence seam (Ã‚Â§4.5).
    layout_store: Arc<LayoutStore>,
    /// The Z3 session engine (chat + agent turns) behind the agent dock.
    sessions: Arc<SessionEngine>,
    /// Stage 3: live workspace trust & privacy state shared with `SessionEngine`
    /// and `DesktopWorkspaceReader`, eliminating the startup-only trust latch.
    trust: Arc<crate::workspace::LiveTrustState>,
    /// Phase Z4: the open workspace (file tree, buffers, Git). None until
    /// the folder picker succeeds; every workspace command answers the typed
    /// no_workspace error while it is unset.
    workspace: Arc<Mutex<Option<Workspace>>>,
    /// Lock-free mirror of the open workspace's canonical root. The workspace
    /// mutex can be held for a whole search scan or git network call, so the
    /// commands that must cancel/coordinate work *before* taking it read the
    /// root here instead. Kept in step with `workspace` by attach/detach.
    workspace_root: Arc<Mutex<Option<PathBuf>>>,
    /// Monotonic id of the newest accepted search. A finished scan publishes
    /// only while its id is still current, so two overlapping searches cannot
    /// show the older result set after the newer one.
    search_epoch: Arc<AtomicU64>,
    /// Phase 9 session slice: the buffer the user actually selected. The
    /// bootstrap prefers it over the first buffer in path order. Cleared when
    /// the buffer closes or a different workspace opens.
    active_buffer: Arc<Mutex<Option<skarn_protocol::BufferId>>>,
    /// Phase Z4b: the language-server bridge for the open workspace, created
    /// lazily on the first editor command (it needs an AppHandle to emit).
    lsp: Arc<Mutex<Option<LspBridge>>>,
    /// The settings-fed LSP paths/args/enabled read at boot. A workspace
    /// switch creates a fresh bridge from these, so the overrides are never
    /// silently ignored.
    lsp_paths: skarn_lsp::LspServerPaths,
    /// Incremented on every workspace switch/close. An event emitted by the
    /// previous root's bridge is dropped before it reaches the event log.
    lsp_epoch: Arc<AtomicU64>,
    /// Phase 8 wave 2: the live workflow runs, keyed by their `WorkflowRun`
    /// request id (the id `WorkflowStop`/`WorkflowDecision` name). One entry
    /// per accepted run; the worker removes its own entry on completion.
    workflow_runs: Arc<Mutex<HashMap<RequestId, ActiveRun>>>,
    /// The host constructor. A `Mutex` so the hermetic tests can swap in a
    /// fake host; production never replaces it.
    workflow_hosts: Arc<Mutex<WorkflowHostFactory>>,
    /// Phase 10: the live ConPTY sessions. A workspace switch/close and the
    /// app exit call `close_all`, which kills every session's process tree.
    terminals: crate::terminal::TerminalManager,
    /// P1 hot-exit: the app-data root the snapshot store lives under
    /// (`<settings dir>/hot-exit`). Tests point it at a tempdir.
    hot_exit_dir: Arc<Mutex<PathBuf>>,
    /// P1 hot-exit: the single background writer. Never blocks a command.
    hot_exit_writer: Arc<HotExitWriter>,
    /// P1 hot-exit: the saved-baseline digest per absolute buffer path. The
    /// snapshot stores this digest so restore can prove the disk file did not
    /// move on.
    hot_exit_digests: Arc<Mutex<HashMap<PathBuf, HotExitDigest>>>,
    /// Path to `agent-preferences.json` alongside `settings.json` (None for
    /// purely in-memory test states that must not touch `%APPDATA%`).
    preferences_path: Option<PathBuf>,
    /// Stage 4: isolated Laya runtime lifecycle manager and latest self-test report.
    laya_manager: Arc<skarn_decision::LayaLifecycleManager>,
    laya_last_self_test: Arc<Mutex<Option<LayaSelfTestReportDto>>>,
    /// Pass H1: recently opened project folders (mirrored with `settings.json`).
    recent_projects: Arc<Mutex<Vec<RecentProjectDto>>>,
    /// Phase 1A: boot startup mode (`agents_standalone` | `editor_split` | `restore_last`).
    startup_mode: Arc<Mutex<skarn_protocol::StartupMode>>,
    /// Phase 1A: last focused surface (`"editor"` | `"agents"`).
    last_active_surface: Arc<Mutex<String>>,
    /// Phase 1A: whether closing the last open window keeps the core alive in the system tray.
    keep_running_in_tray: Arc<Mutex<bool>>,
    /// Serializes read-modify-write operations on `settings.json` across commands and focus events.
    settings_io_lock: Arc<Mutex<()>>,
    /// Deduplicates settings save failure warning toasts until a save succeeds.
    settings_save_warned: Arc<AtomicBool>,
    /// False for `with_settings` no-IO unit tests so background focus tracking never touches `%APPDATA%`.
    persist_settings: bool,
    /// Shell-agnostic platform service hooks (URL open, tray, window focus, native pickers).
    host_services: Arc<std::sync::RwLock<Arc<dyn HostPlatformServices>>>,
    /// Process-authoritative agent preferences shared across surfaces.
    agent_preferences: Arc<AgentPreferencesState>,
    /// Non-blocking startup version checker & explicit CLI updater for external planes.
    plane_updater: Arc<crate::plane_updater::PlaneUpdater>,
    /// Explicit user-triggered one-click installer for external plane CLIs.
    plane_installer: Arc<crate::plane_installer::PlaneInstaller>,
    /// Piped OAuth login controller for Antigravity (`agy acp --login`); cancels on last drop.
    plane_login: Arc<crate::plane_installer::PlaneLoginGuard>,
}

impl Default for SkarnRuntime {
    fn default() -> Self {
        Self::new()
    }
}
