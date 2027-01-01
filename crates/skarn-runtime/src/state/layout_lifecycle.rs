use skarn_protocol::{BufferSnapshotDto, LayoutDto, ProtocolErrorDto, RegionId, SurfaceId};
use skarn_settings::LayoutSettings;
use std::path::{Path, PathBuf};
use url::Url;

use super::{CloseChoice, CloseOutcome, SkarnRuntime};

/// The only hosts `OpenExternal` hands to the OS browser: the project's own
/// pages (the repository and the Releases API) plus the provider consoles
/// the Settings view links to. A WebView anchor cannot navigate, so every
/// external link crosses this allowlist; `file:`, `javascript:`, `data:`,
/// UNC paths and unknown hosts are rejected with a typed error.
const EXTERNAL_URL_HOST_ALLOWLIST: &[&str] = &[
    "api.github.com",
    "console.anthropic.com",
    "github.com",
    "ollama.com",
    "open.bigmodel.cn",
    "openrouter.ai",
    "platform.deepseek.com",
    "platform.openai.com",
];

/// Why [`validate_external_url`] refused a link. Dispatch maps this to the
/// `external_url_rejected` protocol error; the tests assert the variants, so
/// proving a rejection never spawns a process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ExternalUrlRejection {
    Empty,
    Backslash,
    Malformed,
    Scheme,
    MissingHost,
    Credentials,
    Port,
    HostNotAllowed,
}

impl ExternalUrlRejection {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::Empty => "The link is empty.",
            Self::Backslash => "The link must not contain backslashes.",
            Self::Malformed => "The link is not an absolute URL.",
            Self::Scheme => "Only http and https links can be opened.",
            Self::MissingHost => "The link does not name a host.",
            Self::Credentials => "The link must not embed credentials.",
            Self::Port => "The link must not name a port.",
            Self::HostNotAllowed => "The link's host is not on the allowlist.",
        }
    }

    pub(super) fn into_protocol_error(self) -> ProtocolErrorDto {
        ProtocolErrorDto {
            code: "external_url_rejected".into(),
            message: format!("Blocked external link: {}", self.message()),
            retryable: false,
            ..Default::default()
        }
    }
}

/// The pure allowlist check behind `OpenExternal` (it never spawns): an
/// absolute `http`/`https` URL whose host is exactly one of
/// [`EXTERNAL_URL_HOST_ALLOWLIST`], with no credentials, no explicit port and
/// no backslashes (Windows reads them as path separators). Returns the
/// normalized URL to hand to the OS browser.
pub(super) fn validate_external_url(raw: &str) -> Result<String, ExternalUrlRejection> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ExternalUrlRejection::Empty);
    }
    if trimmed.contains('\\') {
        return Err(ExternalUrlRejection::Backslash);
    }
    let parsed = Url::parse(trimmed).map_err(|_| ExternalUrlRejection::Malformed)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ExternalUrlRejection::Scheme);
    }
    let host = parsed.host_str().ok_or(ExternalUrlRejection::MissingHost)?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ExternalUrlRejection::Credentials);
    }
    if parsed.port().is_some() {
        return Err(ExternalUrlRejection::Port);
    }
    if !EXTERNAL_URL_HOST_ALLOWLIST
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(host))
    {
        return Err(ExternalUrlRejection::HostNotAllowed);
    }
    Ok(parsed.to_string())
}

/// The one seam all layout reads and writes route through (Ã‚Â§4.5), so the
/// per-workspace map drops in without touching dispatch. Layout lives in
/// the `layout` section of `settings.json` Ã¢â‚¬â€  not the egui app's
/// `workspace.json` model (Ã‚Â§4.1's decision, with its reasons recorded
/// there).
pub(crate) struct LayoutStore {
    /// The `settings.json` this store persists into. Parameterized so tests
    /// and sandboxed shells point at a tempdir Ã¢â‚¬â€  never the real user profile.
    settings_path: PathBuf,
}

impl LayoutStore {
    pub(crate) fn new(settings_path: PathBuf) -> Self {
        Self { settings_path }
    }

    /// Read the settings file (missing file = first-run defaults). Load
    /// errors propagate: `SaveLayout` maps them to `layout_save_failed`
    /// (Ã‚Â§2.3 item 7) and the in-memory layout is unaffected.
    pub(crate) fn load_settings(
        &self,
    ) -> Result<skarn_settings::Settings, skarn_settings::SkarnError> {
        skarn_settings::Settings::load_from(&self.settings_path)
    }

    /// Ã‚Â§4.5's `load_layout(&Settings)`: the persisted `layout` section as a
    /// sanitized `LayoutDto` (Ã‚Â§4.3 Ã¢â‚¬â€  a persisted value can never wedge the
    /// shell).
    pub(crate) fn load_layout(settings: &skarn_settings::Settings) -> LayoutDto {
        LayoutDto::from(settings.layout.clone()).sanitized()
    }

    /// Ã‚Â§4.5's `persist_layout(&mut Settings, &LayoutDto)`: writes the layout
    /// into the settings' `layout` section and saves the whole file through
    /// the existing atomic temp+rename path (`Settings::save_to`), so every
    /// other section survives.
    pub(crate) fn persist_layout(
        &self,
        settings: &mut skarn_settings::Settings,
        layout: &LayoutDto,
    ) -> Result<(), skarn_settings::SkarnError> {
        settings.layout = LayoutSettings::from(layout.clone());
        settings.save_to(&self.settings_path)
    }

    pub(crate) fn save_settings(
        &self,
        settings: &skarn_settings::Settings,
    ) -> Result<(), skarn_settings::SkarnError> {
        settings.save_to(&self.settings_path)
    }
}

pub(super) fn resolve_editor_open_file_path(
    workspace_root: Option<&Path>,
    raw_file: &str,
) -> String {
    let candidate = Path::new(raw_file);
    if candidate.is_absolute() {
        if let Some(root) = workspace_root {
            if let Ok(rel) = candidate.strip_prefix(root) {
                return rel.to_string_lossy().into_owned();
            }
            if let (Ok(canon_file), Ok(canon_root)) = (
                std::fs::canonicalize(candidate),
                std::fs::canonicalize(root),
            ) {
                if let Ok(rel) = canon_file.strip_prefix(&canon_root) {
                    return rel.to_string_lossy().into_owned();
                }
            }
        }
    }
    raw_file.to_owned()
}

impl SkarnRuntime {
    /// Region-strict routing table: Project (left), Process (bottom), Task (right).
    pub(super) fn apply_toggle(&self, surface: SurfaceId) -> LayoutDto {
        let mut layout = self.layout.lock().expect("layout lock");
        match surface {
            SurfaceId::Files | SurfaceId::Search | SurfaceId::Git | SurfaceId::Workflows => {
                if layout.primary_sidebar_open && layout.activity_view == surface {
                    // Open and already showing this view -> close the sidebar.
                    layout.primary_sidebar_open = false;
                } else {
                    layout.primary_sidebar_open = true;
                    layout.activity_view = surface;
                }
            }
            SurfaceId::Agent => {
                layout.agent_dock_open = !layout.agent_dock_open;
            }
            SurfaceId::Problems | SurfaceId::Terminal | SurfaceId::Decisions => {
                if layout.bottom_dock_open && layout.bottom_view == surface {
                    // Open and already showing this view -> close the dock.
                    layout.bottom_dock_open = false;
                } else {
                    layout.bottom_dock_open = true;
                    layout.bottom_view = surface;
                }
            }
        }
        layout.clone()
    }

    /// Applies an accepted (already clamped) resize and returns the new
    /// layout, or `None` when the clamped value equals the stored value Ã¢â‚¬â€  an
    /// idempotent drag end that succeeds with no event (Ã‚Â§2.3 item 5).
    /// Resizing a closed region is allowed: the size applies when it next
    /// opens. Sanitization runs after every accepted resize (Ã‚Â§4.3) Ã¢â‚¬â€  with a
    /// clamped input and an already-sanitized stored layout it is
    /// idempotent, but it stands so a stale stored value can never survive
    /// an accepted resize.
    pub(super) fn apply_resize(&self, region: RegionId, size_px: f32) -> Option<LayoutDto> {
        let mut layout = self.layout.lock().expect("layout lock");
        // Ã‚Â§2.3 item 5: the no-op rule compares the clamped value against the
        // STORED value Ã¢â‚¬â€  before the mutation, not after it.
        let stored = match region {
            RegionId::PrimarySidebar => layout.primary_sidebar_width_px,
            RegionId::AgentDock => layout.agent_dock_width_px,
            RegionId::BottomDock => layout.bottom_dock_height_px,
        };
        if size_px == stored {
            return None;
        }
        match region {
            RegionId::PrimarySidebar => layout.primary_sidebar_width_px = size_px,
            RegionId::AgentDock => layout.agent_dock_width_px = size_px,
            RegionId::BottomDock => layout.bottom_dock_height_px = size_px,
        }
        *layout = layout.clone().sanitized();
        Some(layout.clone())
    }

    /// The one save path, shared by `SaveLayout` and the close-time save
    /// (Ã‚Â§3.3): read-modify-write `settings.json` through the `LayoutStore`
    /// seam so every other section survives (Ã‚Â§10), then the atomic
    /// temp+rename write (Ã‚Â§4.1).
    pub fn persist_layout(&self) -> Result<(), skarn_settings::SkarnError> {
        let layout = self.layout.lock().expect("layout lock").clone();
        let mut settings = self.layout_store.load_settings()?;
        self.layout_store.persist_layout(&mut settings, &layout)
    }

    /// Stop every live ConPTY session and its process tree. Called when the
    /// window is allowed to close; a workspace switch calls the same manager
    /// path from `attach_workspace`/`detach_workspace`.
    pub fn shutdown_terminals(&self) -> usize {
        self.plane_login.cancel_all_sync();
        self.terminals.close_all()
    }

    /// Every open buffer with unsaved edits, path-sorted. The close prompt
    /// uses this snapshot and then drops the workspace lock before showing a
    /// native dialog.
    pub fn dirty_buffers(&self) -> Vec<BufferSnapshotDto> {
        self.with_workspace(|workspace| {
            Ok(workspace
                .buffers()
                .into_iter()
                .filter(|buffer| buffer.dirty)
                .collect())
        })
        .unwrap_or_default()
    }

    /// The testable close seam: prompt, then save/discard/cancel. No lock is
    /// held across `prompt`; each save re-locks the workspace. `main.rs`
    /// supplies the real rfd dialog, tests supply a closure that returns the
    /// choice without touching a window.
    pub fn handle_close_request<F>(&self, prompt: F) -> CloseOutcome
    where
        F: FnOnce(&[BufferSnapshotDto]) -> CloseChoice,
    {
        let dirty = self.dirty_buffers();
        if dirty.is_empty() {
            // Clean close: drop any snapshot left by an earlier dirty state.
            self.hot_exit_save_sync();
            return CloseOutcome::Close { saved: 0 };
        }

        match prompt(&dirty) {
            CloseChoice::Cancel => CloseOutcome::Stay,
            CloseChoice::Discard => {
                // The user chose to lose these edits, but a crash after this
                // point still recovers them until the process is gone.
                self.hot_exit_save_sync();
                CloseOutcome::Close { saved: 0 }
            }
            CloseChoice::Save => {
                let mut saved = 0;
                for buffer in &dirty {
                    if let Err(error) =
                        self.with_workspace(|workspace| workspace.save_buffer(&buffer.buffer_id))
                    {
                        // Snapshot whatever is still dirty before the window
                        // stays open, so a later crash cannot lose it.
                        self.hot_exit_save_sync();
                        return CloseOutcome::SaveFailed {
                            saved,
                            message: format!(
                                "Could not save '{}': {}",
                                buffer.path.as_str(),
                                error.message
                            ),
                        };
                    }
                    saved += 1;
                }
                // Every buffer is clean now: the snapshot must go.
                self.hot_exit_save_sync();
                CloseOutcome::Close { saved }
            }
        }
    }
}
