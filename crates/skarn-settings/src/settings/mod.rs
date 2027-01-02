//! The `settings.json` schema and its persistence (ARCHITECTURE.md §8.1,
//! §10.7).
//!
//! The schema is versioned with a `_v` field. On read, any `_v != 1` file is
//! wiped (deleted and rewritten with defaults) and the caller gets a
//! [`SkarnError::Config`] it can toast. Every field carries a serde default
//! so old or partial files load with the documented defaults filled in.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
pub use skarn_protocol::StartupMode;

use paths::{normalize_project_key, normalize_workspace_key};

mod paths;
mod persistence;
mod providers;
mod sections;
#[cfg(test)]
pub(crate) mod tests;

pub use paths::{
    env_var_with_legacy_fallback, env_var_with_legacy_source, legacy_settings_dir_if_active,
    migrate_legacy_settings_dir, normalize_workspace_path, project_basename, write_atomic,
    CONFIG_DIR, LEGACY_CONFIG_DIR, LEGACY_SETTINGS_DIR_ENV, MIGRATION_MARKER_FILE,
    SETTINGS_DIR_ENV, SETTINGS_FILE_NAME,
};
pub use persistence::load_from_with_legacy_fallback;
pub use providers::{
    sanitize_plane_install_root, CustomAuthHeaderMode, DecisionProviderSettings, GeminiTierMode,
    PlaneBinaryOverrides, DEFAULT_GEMINI_DECISIONS_BASE_URL, DEFAULT_GEMINI_DECISIONS_MODEL,
    DEFAULT_JEV_BASE_URL, DEFAULT_JEV_MODEL,
};
pub use sections::{
    AgentSettings, EditorSettings, KeybindsSettings, LayoutSettings, LspSettings,
    ProviderHarnessConfig, SkarnSettings, UiSettings,
};

// ---------------------------------------------------------------------------
// Schema version & provider / editor validation constants.
// ---------------------------------------------------------------------------

/// The schema version of `settings.json` (ARCHITECTURE.md §8.1).
pub const SCHEMA_VERSION: u32 = 1;

fn default_version() -> u32 {
    SCHEMA_VERSION
}

/// The provider ids the desktop's Connect modal offers, in display order.
/// `skarn.disabled_providers` is validated against this list: an unknown id
/// is a client bug, not a future provider the shell can guess.
pub const KNOWN_PROVIDER_IDS: [&str; 7] = [
    "anthropic",
    "openai",
    "ollama",
    "custom",
    "deepseek",
    "openrouter",
    "glm",
];

/// True when `id` names a provider the desktop knows (`KNOWN_PROVIDER_IDS`).
pub fn is_known_provider(id: &str) -> bool {
    KNOWN_PROVIDER_IDS.contains(&id)
}

/// Inclusive ranges the desktop validates a settings patch against. Kept here
/// so the schema's documented range and the shell's check share one source.
pub const EDITOR_FONT_SIZE_MIN: u32 = 8;
pub const EDITOR_FONT_SIZE_MAX: u32 = 32;
pub const EDITOR_TAB_SIZE_MIN: u32 = 1;
pub const EDITOR_TAB_SIZE_MAX: u32 = 8;

// ---------------------------------------------------------------------------
// The schema.
// ---------------------------------------------------------------------------

/// The root of `settings.json` (ARCHITECTURE.md §8.1). `Send + Sync` (plain
/// data, no interior mutability — ARCHITECTURE.md §12).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// The `_v` schema-version field. Anything other than
    /// [`SCHEMA_VERSION`] is wiped on load.
    #[serde(rename = "_v", default = "default_version")]
    pub version: u32,

    #[serde(default)]
    pub editor: EditorSettings,

    #[serde(default)]
    pub ui: UiSettings,

    #[serde(default)]
    pub lsp: LspSettings,

    #[serde(default, alias = "selora")] // skarn-v1-migration-compat
    pub skarn: SkarnSettings,

    #[serde(default)]
    pub keybinds: KeybindsSettings,

    /// `layout.*` (Phase Z2, docs/ui/PHASE_Z2_ARCHITECTURE.md §4.2) — the
    /// Tauri shell's workbench layout. Additive and serde-defaulted: a
    /// pre-Z2 settings.json (no `layout` key) loads unchanged with the
    /// §1.1 defaults, so `_v` stays 1. The egui app's own layout state
    /// (`ui.sidebar_width` / `ui.chat_sidebar_width`) is untouched —
    /// reconciling the two at cutover is a Z6 decision.
    #[serde(default)]
    pub layout: LayoutSettings,

    /// `agent.*` (ARCHITECTURE.md §17.3, §17.5) — the loop caps and the
    /// bash tool's shell/allowlist. Defaults are the spec's; every field
    /// is serde-defaulted so pre-Phase-5 settings.json loads unchanged.
    ///
    /// Boxed: `Settings` is cloned per effect-send and per dialog frame,
    /// and the unboxed section pushed `Settings` past clippy's
    /// large-enum-variant threshold for `Effect::SettingsSave` /
    /// `AppMessage::SettingsLoaded` (serde treats the box as
    /// transparent — the JSON is identical).
    #[serde(default)]
    pub agent: Box<AgentSettings>,

    /// Stage 4: Decision provider configuration (Laya, TypeSafe Jev, Google
    /// Gemini Decisions API, Custom structured-decision endpoint, and global
    /// routing order). API keys live exclusively in the OS Credential Manager.
    #[serde(default)]
    pub decision_providers: DecisionProviderSettings,

    /// Optional per-plane CLI binary path overrides (`None` = auto-detect on
    /// `PATH` and standard user-local install directories).
    #[serde(default, skip_serializing_if = "PlaneBinaryOverrides::is_empty")]
    pub plane_binaries: PlaneBinaryOverrides,

    /// Optional custom root directory where one-click Coding Plane CLI installs
    /// are placed (`None` = Skarn's platform data dir `<app_data>/tools`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane_install_root: Option<String>,

    /// Last-selected ready execution plane id persisted across restarts
    /// (`None` = default to `native_skarn`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_execution_plane: Option<String>,

    /// Pass H1: Most recently opened project folders (newest first).
    #[serde(default)]
    pub recent_projects: Vec<RecentProject>,

    /// Hotfix 2: Normalized workspace folders explicitly trusted by the user
    /// (canonicalized with any Windows `\\?\` verbatim prefix stripped).
    #[serde(default)]
    pub trusted_workspaces: Vec<PathBuf>,

    /// Phase 1A: Boot startup surface preference (`editor_split` default).
    #[serde(default)]
    pub startup_mode: StartupMode,

    /// Phase 1A: Most recently focused peer window surface (`"editor"` | `"agents"`).
    #[serde(default = "skarn_protocol::default_last_active_surface")]
    pub last_active_surface: String,

    /// Phase 1A: Keep the shared Rust core alive in the system tray when the last window closes.
    #[serde(default)]
    pub keep_running_in_tray: bool,
}

/// Maximum number of recent project entries retained in `settings.json`.
pub const MAX_RECENT_PROJECTS: usize = 20;

/// One recently opened workspace folder entry stored in `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProject {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub last_opened_at: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            editor: EditorSettings::default(),
            ui: UiSettings::default(),
            lsp: LspSettings::default(),
            skarn: SkarnSettings::default(),
            keybinds: KeybindsSettings::default(),
            layout: LayoutSettings::default(),
            agent: Box::new(AgentSettings::default()),
            decision_providers: DecisionProviderSettings::default(),
            plane_binaries: PlaneBinaryOverrides::default(),
            plane_install_root: None,
            last_execution_plane: None,
            recent_projects: Vec::new(),
            trusted_workspaces: Vec::new(),
            startup_mode: StartupMode::default(),
            last_active_surface: skarn_protocol::default_last_active_surface(),
            keep_running_in_tray: false,
        }
    }
}

impl Settings {
    /// Insert or promote `path` to the front of `recent_projects`, keeping at
    /// most [`MAX_RECENT_PROJECTS`] unique entries ordered newest-first.
    pub fn record_recent_project(&mut self, path: &Path, now_ms: u64) {
        let normalized = normalize_workspace_path(path);
        let raw_path = normalized.to_string_lossy().into_owned();
        let norm_new = normalize_project_key(&raw_path);
        let alt_norm = normalize_project_key(&path.to_string_lossy());
        let name = project_basename(&normalized);
        self.recent_projects.retain(|entry| {
            let key = normalize_project_key(&entry.path);
            key != norm_new && key != alt_norm
        });
        self.recent_projects.insert(
            0,
            RecentProject {
                path: raw_path,
                name,
                last_opened_at: now_ms,
            },
        );
        self.recent_projects.truncate(MAX_RECENT_PROJECTS);
    }

    /// Return `true` when `path` matches an entry in [`Self::trusted_workspaces`]
    /// after canonicalization, Windows `\\?\` stripping, and platform case normalization.
    pub fn is_workspace_trusted(&self, path: &Path) -> bool {
        let target_key = normalize_workspace_key(path);
        self.trusted_workspaces
            .iter()
            .any(|entry| normalize_workspace_key(entry) == target_key)
    }

    /// Add `path` (normalized) to [`Self::trusted_workspaces`], deduplicating any
    /// equivalent existing entry. Returns the normalized path.
    pub fn trust_workspace(&mut self, path: &Path) -> PathBuf {
        let normalized = normalize_workspace_path(path);
        let text = normalized.to_string_lossy();
        if text.trim().is_empty() {
            return normalized;
        }
        let key = normalize_project_key(&text);
        self.trusted_workspaces
            .retain(|entry| normalize_workspace_key(entry) != key);
        self.trusted_workspaces.push(normalized.clone());
        normalized
    }

    /// Remove `path` (matching after normalization) from [`Self::trusted_workspaces`].
    /// Returns `true` when at least one entry was removed.
    pub fn revoke_workspace_trust(&mut self, path: &Path) -> bool {
        let target_key = normalize_workspace_key(path);
        let before = self.trusted_workspaces.len();
        self.trusted_workspaces
            .retain(|entry| normalize_workspace_key(entry) != target_key);
        self.trusted_workspaces.len() != before
    }

    /// Normalize and deduplicate [`Self::trusted_workspaces`] entries loaded from disk.
    pub fn sanitize_trusted_workspaces(&mut self) {
        let raw = std::mem::take(&mut self.trusted_workspaces);
        let mut seen = std::collections::BTreeSet::new();
        for entry in raw {
            let norm = normalize_workspace_path(&entry);
            let text = norm.to_string_lossy();
            if text.trim().is_empty() {
                continue;
            }
            let key = normalize_project_key(&text);
            if seen.insert(key) {
                self.trusted_workspaces.push(norm);
            }
        }
    }
}
