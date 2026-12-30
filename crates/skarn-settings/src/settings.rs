//! The `settings.json` schema and its persistence (ARCHITECTURE.md §8.1,
//! §10.7).
//!
//! The schema is versioned with a `_v` field. On read, any `_v != 1` file is
//! wiped (deleted and rewritten with defaults) and the caller gets a
//! [`SkarnError::Config`] it can toast. Every field carries a serde default
//! so old or partial files load with the documented defaults filled in.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use skarn_core::SkarnError;
pub use skarn_protocol::StartupMode;

/// The schema version of `settings.json` (ARCHITECTURE.md §8.1).
pub const SCHEMA_VERSION: u32 = 1;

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

// ---------------------------------------------------------------------------
// Defaults (ARCHITECTURE.md §8.1 — every value in the schema's example JSON).
// ---------------------------------------------------------------------------

fn default_version() -> u32 {
    SCHEMA_VERSION
}

fn default_font_family() -> String {
    "JetBrains Mono".into()
}

fn default_font_size() -> u32 {
    14
}

fn default_tab_size() -> u32 {
    4
}

fn default_line_numbers() -> bool {
    true
}

fn default_theme() -> String {
    "skarn-dark".into()
}

fn default_sidebar_width() -> u32 {
    240
}

fn default_chat_sidebar_width() -> u32 {
    360
}

fn default_base_url() -> String {
    String::new()
}

fn default_command_palette() -> String {
    "Ctrl+Shift+P".into()
}

fn default_fuzzy_find() -> String {
    "Ctrl+P".into()
}

fn default_toggle_chat() -> String {
    "Ctrl+L".into()
}

fn default_save() -> String {
    "Ctrl+S".into()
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

pub const DEFAULT_JEV_MODEL: &str = "jev-latest";
pub const DEFAULT_JEV_BASE_URL: &str = "https://api.typesafe.ai/v1/systemone";
pub const DEFAULT_GEMINI_DECISIONS_MODEL: &str = "gemini-decision-1";
pub const DEFAULT_GEMINI_DECISIONS_BASE_URL: &str =
    "https://generativelanguage.googleapis.com/v1beta/decisions";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeminiTierMode {
    #[default]
    Free,
    Paid,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomAuthHeaderMode {
    #[default]
    Bearer,
    XApiKey,
}

fn default_true() -> bool {
    true
}

fn default_jev_model() -> String {
    DEFAULT_JEV_MODEL.to_owned()
}

fn default_jev_base_url() -> String {
    DEFAULT_JEV_BASE_URL.to_owned()
}

fn default_gemini_model() -> String {
    DEFAULT_GEMINI_DECISIONS_MODEL.to_owned()
}

fn default_gemini_base_url() -> String {
    DEFAULT_GEMINI_DECISIONS_BASE_URL.to_owned()
}

fn default_decision_provider_order() -> Vec<String> {
    vec![
        "laya".to_owned(),
        "jev".to_owned(),
        "gemini".to_owned(),
        "custom".to_owned(),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionProviderSettings {
    #[serde(default)]
    pub laya_profile: skarn_decision::LayaInstallProfile,
    #[serde(default)]
    pub laya_active_version: Option<String>,
    #[serde(default = "default_true")]
    pub laya_enabled: bool,

    #[serde(default)]
    pub jev_enabled: bool,
    #[serde(default = "default_jev_model")]
    pub jev_model: String,
    #[serde(default = "default_jev_base_url")]
    pub jev_base_url: String,

    #[serde(default)]
    pub gemini_enabled: bool,
    #[serde(default = "default_gemini_model")]
    pub gemini_model: String,
    #[serde(default = "default_gemini_base_url")]
    pub gemini_base_url: String,
    #[serde(default)]
    pub gemini_tier_mode: GeminiTierMode,
    #[serde(default)]
    pub gemini_free_tier_acknowledged: bool,

    #[serde(default)]
    pub custom_enabled: bool,
    #[serde(default)]
    pub custom_endpoint_url: String,
    #[serde(default)]
    pub custom_model_id: String,
    #[serde(default)]
    pub custom_auth_header_mode: CustomAuthHeaderMode,

    #[serde(default = "default_decision_provider_order")]
    pub provider_order: Vec<String>,
}

impl Default for DecisionProviderSettings {
    fn default() -> Self {
        Self {
            laya_profile: skarn_decision::LayaInstallProfile::default(),
            laya_active_version: None,
            laya_enabled: true,
            jev_enabled: false,
            jev_model: default_jev_model(),
            jev_base_url: default_jev_base_url(),
            gemini_enabled: false,
            gemini_model: default_gemini_model(),
            gemini_base_url: default_gemini_base_url(),
            gemini_tier_mode: GeminiTierMode::Free,
            gemini_free_tier_acknowledged: false,
            custom_enabled: false,
            custom_endpoint_url: String::new(),
            custom_model_id: String::new(),
            custom_auth_header_mode: CustomAuthHeaderMode::Bearer,
            provider_order: default_decision_provider_order(),
        }
    }
}

/// Trim whitespace and convert empty strings into `None` for `plane_install_root`.
pub fn sanitize_plane_install_root(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Normalize a persisted execution plane id, converting blank or invalid ids to `None`.
pub fn sanitize_last_execution_plane(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && skarn_protocol::validate_stable_id(s).is_ok())
        .map(str::to_owned)
}

/// Optional per-plane CLI executable path overrides for external coding planes.
/// Empty or `None` falls back to auto-detection on `PATH` and user-local directories.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaneBinaryOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antigravity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_cli: Option<String>,
}

impl PlaneBinaryOverrides {
    pub fn is_empty(&self) -> bool {
        self.antigravity.is_none()
            && self.claude_agent.is_none()
            && self.codex.is_none()
            && self.gemini_cli.is_none()
    }

    /// Trim whitespace and convert empty strings into `None`.
    pub fn sanitize(&mut self) {
        for slot in [
            &mut self.antigravity,
            &mut self.claude_agent,
            &mut self.codex,
            &mut self.gemini_cli,
        ] {
            if let Some(raw) = slot.take() {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    *slot = Some(trimmed.to_owned());
                }
            }
        }
    }
}

/// `editor.*` (ARCHITECTURE.md §8.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditorSettings {
    #[serde(default = "default_font_family")]
    pub font_family: String,

    #[serde(default = "default_font_size")]
    pub font_size: u32,

    #[serde(default = "default_tab_size")]
    pub tab_size: u32,

    #[serde(default = "default_line_numbers")]
    pub line_numbers: bool,

    #[serde(default)]
    pub minimap: bool,

    #[serde(default)]
    pub word_wrap: bool,
}

/// `ui.*` (ARCHITECTURE.md §8.1). `theme` is `"skarn-dark"` by default;
/// `"light"` selects the Moonlight palette. `"dark"` and `"space-black"`
/// are accepted aliases for the ink ramp. `"system"` follows OS appearance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiSettings {
    #[serde(default = "default_theme")]
    pub theme: String,

    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: u32,

    #[serde(default = "default_chat_sidebar_width")]
    pub chat_sidebar_width: u32,

    /// DESIGN_TOKENS.md §7.4: `orbit`/`pulse`/`wave`/`spin`/`comet` become
    /// static under reduced motion (`fade`/`bloom` stay). Default off.
    #[serde(default)]
    pub reduce_motion: bool,

    /// Check GitHub Releases once per launch and offer the newer installer
    /// in-app. Default on; turning it off only stops the automatic check -
    /// the About dialog's manual check keeps working.
    #[serde(default = "default_check_for_updates")]
    pub check_for_updates: bool,
}

fn default_check_for_updates() -> bool {
    true
}

/// `lsp.*` (ARCHITECTURE.md §8.1) — `None` means "resolve from PATH".
///
/// `*_args` replace the registry's built-in arguments only when non-empty
/// (an empty list keeps the default, e.g. TypeScript's `--stdio`). `enabled`
/// is the master switch: false starts no language server and makes an LSP
/// restart answer the typed `lsp_disabled` error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LspSettings {
    #[serde(default)]
    pub rust_analyzer_path: Option<String>,

    #[serde(default)]
    pub typescript_server_path: Option<String>,

    #[serde(default)]
    pub rust_analyzer_args: Vec<String>,

    #[serde(default)]
    pub typescript_server_args: Vec<String>,

    #[serde(default = "default_lsp_enabled")]
    pub enabled: bool,
}

fn default_lsp_enabled() -> bool {
    true
}

impl Default for LspSettings {
    fn default() -> Self {
        Self {
            rust_analyzer_path: None,
            typescript_server_path: None,
            rust_analyzer_args: Vec::new(),
            typescript_server_args: Vec::new(),
            enabled: default_lsp_enabled(),
        }
    }
}

/// Card M1: per-provider curated enabled-model allowlist and custom model IDs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderHarnessConfig {
    #[serde(default)]
    pub enabled_models: Vec<String>,
    #[serde(default)]
    pub custom_models: Vec<String>,
}

/// `skarn.*` (ARCHITECTURE.md §8.1). The API key is NOT here — it lives in
/// the OS keyring (Phase 4) and never in a file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkarnSettings {
    #[serde(default = "default_base_url")]
    pub base_url: String,

    #[serde(default)]
    pub active_model: Option<String>,

    /// Providers the user turned off in Settings > Providers ("Assistant
    /// providers"). Ids come from [`KNOWN_PROVIDER_IDS`]. This only gates
    /// provider selection and visibility in the shell; it never changes the
    /// stored key, the active model, or makes a network call.
    #[serde(default)]
    pub disabled_providers: Vec<String>,

    /// Card M1: per-provider model allowlist (`enabled_models`) and manual
    /// custom model IDs (`custom_models`), keyed by normalized provider id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_models: BTreeMap<String, ProviderHarnessConfig>,
}

/// `keybinds.*` (ARCHITECTURE.md §8.1) — string values like
/// `"Ctrl+Shift+P"`, parsed by [`crate::Keybind::parse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeybindsSettings {
    #[serde(default = "default_command_palette")]
    pub command_palette: String,

    #[serde(default = "default_fuzzy_find")]
    pub fuzzy_find: String,

    #[serde(default = "default_toggle_chat")]
    pub toggle_chat: String,

    #[serde(default = "default_save")]
    pub save: String,
}

/// `agent.*` (ARCHITECTURE.md §17.3, §17.5) — the agent-loop caps and
/// the bash tool's shell + auto-run allowlist. 5c reads the caps, 5b
/// reads the shell/allowlist; both land in Phase 5.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSettings {
    /// Risky shell commands require explicit workspace trust; read-only
    /// allowlisted commands still auto-run.
    #[serde(default)]
    pub workspace_trusted: bool,

    /// Maximum individual tool calls per turn (default 100).
    #[serde(default = "default_agent_max_iterations")]
    pub max_iterations: u32,

    /// Max wall-clock seconds per turn (§17.3: default 600 = 10 min).
    #[serde(default = "default_agent_max_turn_secs")]
    pub max_turn_secs: u64,

    /// Max estimated USD cost per turn (§17.3: default 1.00).
    #[serde(default = "default_agent_max_cost_usd")]
    pub max_cost_usd: f64,

    /// The bash shell (§17.5: on Windows `pwsh` if installed, else
    /// `powershell`; on Unix `$SHELL` / `/bin/bash` / `/bin/sh` — an empty
    /// default means auto-resolve on both platforms).
    #[serde(default = "default_agent_shell")]
    pub shell: String,

    /// Read-only commands that auto-run without a card (§17.5's list;
    /// prefix match, user-editable).
    #[serde(default = "default_agent_auto_approve_commands")]
    pub auto_approve_commands: Vec<String>,

    /// §17.1 `web_search`: the optional Brave Search API key (DuckDuckGo
    /// Lite is the no-key default).
    ///
    /// Posture (owner-signed-off, Phase 5): this is plaintext at rest in
    /// settings.json — the user's chosen configuration file (the VS Code
    /// extension-key posture). A `skip_serializing` field would be
    /// silently deleted by the next unrelated `SettingsSave` (the shell's
    /// SelectModel route clones and saves the whole `Settings`), and
    /// keyring-only storage would make the feature unconfigurable today
    /// (no settings-dialog field exists for it). The no-echo half of
    /// §17.2 is the invariant to protect: the key must never land in
    /// workspace.json, logs, tool results, or the bash environment, and
    /// the router-side copy (`AgentToolSettings::brave_api_key`) stays
    /// `skip_serializing` (router.rs, frozen) — its only sink is the
    /// `X-Subscription-Token` header.
    ///
    /// Follow-up (post-Phase-5, owner decision): OS keyring storage like
    /// the Skarn key, plus a settings-dialog field so it stays
    /// configurable.
    #[serde(default)]
    pub brave_search_api_key: Option<String>,

    /// Stage 3: privacy mode — blocks cloud decision providers at the
    /// orchestrator boundary when enabled.
    #[serde(default)]
    pub local_only: bool,

    /// Stage 3: persisted project-level scoped grants (`AllowProject` / `DenyProject`).
    /// Any `AllowSession`/`AllowOnce` or `AllowProject` targeting `High`/`Critical`
    /// risk is stripped on load (`GrantExceedsRiskCeiling`).
    #[serde(default)]
    pub scoped_grants: Vec<skarn_decision::ScopedGrantEntry>,

    /// Global default workspace permission mode (`review` safe default).
    #[serde(default = "default_permission_mode")]
    pub default_permission_mode: skarn_decision::PermissionMode,
}

/// `layout.*` — the Tauri shell's workbench layout (Phase Z2, docs/ui/
/// PHASE_Z2_ARCHITECTURE.md §4.2). Global in Z2; the workspace-picker slice
/// adds per-workspace overrides (§4.5 of that contract). Every field is
/// serde-defaulted so a pre-Z2 settings.json loads unchanged, and the
/// defaults delegate to the protocol's §1.1 constants, which are the single
/// source of truth. The JSON spellings are the protocol's snake_case wire
/// names (`"bottom_view": "output"`), so the file and the wire share one
/// vocabulary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutSettings {
    #[serde(default = "default_primary_sidebar_width_px")]
    pub primary_sidebar_width_px: f32,

    #[serde(default = "default_agent_dock_width_px")]
    pub agent_dock_width_px: f32,

    #[serde(default = "default_agent_dock_open")]
    pub agent_dock_open: bool,

    #[serde(default = "default_bottom_dock_height_px")]
    pub bottom_dock_height_px: f32,

    #[serde(default)]
    pub bottom_dock_open: bool,

    #[serde(
        default = "default_bottom_view",
        deserialize_with = "skarn_protocol::deserialize_bottom_view"
    )]
    pub bottom_view: skarn_protocol::SurfaceId,

    #[serde(default = "default_editor_splits")]
    pub editor_splits: u8,

    #[serde(
        default = "default_activity_view",
        deserialize_with = "skarn_protocol::deserialize_activity_view"
    )]
    pub activity_view: skarn_protocol::SurfaceId,

    #[serde(default = "default_primary_sidebar_open")]
    pub primary_sidebar_open: bool,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            primary_sidebar_width_px: default_primary_sidebar_width_px(),
            agent_dock_width_px: default_agent_dock_width_px(),
            agent_dock_open: default_agent_dock_open(),
            bottom_dock_height_px: default_bottom_dock_height_px(),
            bottom_dock_open: false,
            bottom_view: default_bottom_view(),
            editor_splits: default_editor_splits(),
            activity_view: default_activity_view(),
            primary_sidebar_open: default_primary_sidebar_open(),
        }
    }
}

/// The load direction: the persisted section as a protocol DTO. The desktop
/// state sanitizes it (protocol §4.3) before use.
impl From<LayoutSettings> for skarn_protocol::LayoutDto {
    fn from(settings: LayoutSettings) -> Self {
        Self {
            primary_sidebar_width_px: settings.primary_sidebar_width_px,
            agent_dock_width_px: settings.agent_dock_width_px,
            agent_dock_open: settings.agent_dock_open,
            bottom_dock_height_px: settings.bottom_dock_height_px,
            bottom_dock_open: settings.bottom_dock_open,
            bottom_view: settings.bottom_view,
            editor_splits: settings.editor_splits,
            activity_view: settings.activity_view,
            primary_sidebar_open: settings.primary_sidebar_open,
        }
    }
}

/// The save direction: the authoritative in-memory DTO as the persisted
/// section.
impl From<skarn_protocol::LayoutDto> for LayoutSettings {
    fn from(layout: skarn_protocol::LayoutDto) -> Self {
        Self {
            primary_sidebar_width_px: layout.primary_sidebar_width_px,
            agent_dock_width_px: layout.agent_dock_width_px,
            agent_dock_open: layout.agent_dock_open,
            bottom_dock_height_px: layout.bottom_dock_height_px,
            bottom_dock_open: layout.bottom_dock_open,
            bottom_view: layout.bottom_view,
            editor_splits: layout.editor_splits,
            activity_view: layout.activity_view,
            primary_sidebar_open: layout.primary_sidebar_open,
        }
    }
}

// --- layout defaults: delegates to the protocol's §1.1 constants (§4.2), so
// the serde defaults, `LayoutSettings::default()`, and the constants can
// never diverge. The open-state literals are §1.1's first-run column. ---

fn default_primary_sidebar_width_px() -> f32 {
    skarn_protocol::PRIMARY_SIDEBAR_DEFAULT_PX
}

fn default_agent_dock_width_px() -> f32 {
    skarn_protocol::AGENT_DOCK_DEFAULT_PX
}

fn default_agent_dock_open() -> bool {
    // §1.1's first-run state: closed.
    false
}

fn default_bottom_dock_height_px() -> f32 {
    skarn_protocol::BOTTOM_DOCK_DEFAULT_PX
}

fn default_bottom_view() -> skarn_protocol::SurfaceId {
    skarn_protocol::SurfaceId::Terminal
}

fn default_editor_splits() -> u8 {
    skarn_protocol::EDITOR_SPLITS_MIN
}

fn default_activity_view() -> skarn_protocol::SurfaceId {
    skarn_protocol::SurfaceId::Files
}

fn default_primary_sidebar_open() -> bool {
    // §1.1's first-run state: open.
    true
}

fn default_agent_max_iterations() -> u32 {
    100
}

fn default_agent_max_turn_secs() -> u64 {
    600
}

fn default_agent_max_cost_usd() -> f64 {
    1.0
}

#[cfg(windows)]
fn default_agent_shell() -> String {
    "powershell".into()
}

/// Unix defaults to auto-resolution (`$SHELL` / `/bin/bash` / `/bin/sh`)
/// rather than serializing a Windows-only shell name into settings.
#[cfg(not(windows))]
fn default_agent_shell() -> String {
    String::new()
}

fn default_permission_mode() -> skarn_decision::PermissionMode {
    skarn_decision::PermissionMode::Review
}

fn default_agent_auto_approve_commands() -> Vec<String> {
    [
        "git status",
        "git diff",
        "git log",
        "git show",
        "ls",
        "dir",
        "cat",
        "type",
        "Get-Content",
        "Get-ChildItem",
        "cargo check",
        "cargo build",
        "cargo test",
        "cargo clippy",
        "cargo tree",
        "node --version",
        "rustc --version",
        "where",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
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
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let raw_path = canonical.to_string_lossy().into_owned();
        let norm_new = normalize_project_key(&raw_path);
        let alt_norm = normalize_project_key(&path.to_string_lossy());
        let name = project_basename(&canonical);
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
        let key = normalize_project_key(&normalized.to_string_lossy());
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

/// Canonicalize `path` when possible and strip any Windows `\\?\` verbatim prefix
/// and trailing path separators so persisted workspace trust entries remain clean
/// and portable across APIs.
pub fn normalize_workspace_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let stripped = strip_verbatim_str(&raw);
    let trimmed = stripped.trim().trim_end_matches(['/', '\\']);
    #[cfg(windows)]
    {
        // Keep bare drive roots like `C:\` valid.
        if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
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

fn strip_verbatim_str(raw: &str) -> &str {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        let _ = rest;
        // Preserve UNC roots safely by leaving prefix stripping for drive paths
        raw
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest
    } else {
        raw
    }
}

fn normalize_workspace_key(path: &Path) -> String {
    let norm = normalize_workspace_path(path);
    normalize_project_key(&norm.to_string_lossy())
}

fn normalize_project_key(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(['/', '\\']);
    #[cfg(windows)]
    {
        let stripped = trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed);
        stripped.replace('/', "\\").to_ascii_lowercase()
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

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            font_family: default_font_family(),
            font_size: default_font_size(),
            tab_size: default_tab_size(),
            line_numbers: default_line_numbers(),
            minimap: false,
            word_wrap: false,
        }
    }
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            sidebar_width: default_sidebar_width(),
            chat_sidebar_width: default_chat_sidebar_width(),
            reduce_motion: false,
            check_for_updates: default_check_for_updates(),
        }
    }
}

impl Default for SkarnSettings {
    fn default() -> Self {
        Self {
            base_url: default_base_url(),
            active_model: None,
            disabled_providers: Vec::new(),
            provider_models: BTreeMap::new(),
        }
    }
}

impl Default for KeybindsSettings {
    fn default() -> Self {
        Self {
            command_palette: default_command_palette(),
            fuzzy_find: default_fuzzy_find(),
            toggle_chat: default_toggle_chat(),
            save: default_save(),
        }
    }
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            workspace_trusted: false,
            max_iterations: default_agent_max_iterations(),
            max_turn_secs: default_agent_max_turn_secs(),
            max_cost_usd: default_agent_max_cost_usd(),
            shell: default_agent_shell(),
            auto_approve_commands: default_agent_auto_approve_commands(),
            brave_search_api_key: None,
            local_only: false,
            scoped_grants: Vec::new(),
            default_permission_mode: default_permission_mode(),
        }
    }
}

// ---------------------------------------------------------------------------
// Persistence (ARCHITECTURE.md §10.7).
// ---------------------------------------------------------------------------

impl Settings {
    /// Load from `%APPDATA%\skarn\settings.json`, falling back read-only to
    /// the legacy directory when `%APPDATA%\skarn\settings.json` is absent.
    ///
    /// A missing file yields the defaults (first run). A `_v` mismatch wipes
    /// the file (see [`Settings::load_from`]) and returns the `Config` error
    /// the caller should toast.
    pub fn load() -> Result<Settings, SkarnError> {
        let new_path = Settings::default_path();
        let old_path = legacy_settings_dir_if_active().map(|dir| dir.join(SETTINGS_FILE_NAME));
        load_from_with_legacy_fallback(&new_path, old_path.as_deref())
    }

    /// Load from an explicit path. Hermetic — this is the variant tests (and
    /// any sandboxed shell) use so they never touch the real `%APPDATA%`.
    pub fn load_from(path: &Path) -> Result<Settings, SkarnError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Settings::default());
            }
            Err(e) => return Err(SkarnError::Io(e)),
        };

        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| SkarnError::Config(format!("settings file is not valid JSON: {e}")))?;

        let version = value
            .get("_v")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if version != u64::from(SCHEMA_VERSION) {
            // ARCHITECTURE.md §8.1: "run a migration (or wipe with a toast)".
            // We wipe: delete the unusable file and rewrite the defaults so
            // the next load is clean, then surface the toast-able error.
            let _ = std::fs::remove_file(path);
            let _ = Settings::default().save_to(path);
            return Err(SkarnError::Config(format!(
                "settings schema version {version} is unsupported; settings were wiped and reset to defaults"
            )));
        }

        let mut settings: Settings = serde_json::from_value(value).map_err(|e| {
            SkarnError::Config(format!("settings file does not match the schema: {e}"))
        })?;
        settings.sanitize_scoped_grants();
        settings.sanitize_trusted_workspaces();
        settings.plane_binaries.sanitize();
        settings.plane_install_root =
            sanitize_plane_install_root(settings.plane_install_root.as_deref());
        settings.last_execution_plane =
            sanitize_last_execution_plane(settings.last_execution_plane.as_deref());
        Ok(settings)
    }

    /// Enforce `GrantExceedsRiskCeiling` on persisted grants: strip any
    /// non-persistent (`AllowOnce`, `AllowSession`) or `High`/`Critical` allow
    /// entries loaded from disk.
    pub fn sanitize_scoped_grants(&mut self) {
        let filtered: Vec<skarn_decision::ScopedGrantEntry> =
            std::mem::take(&mut self.agent.scoped_grants)
                .into_iter()
                .filter(|entry| {
                    !(matches!(
                        entry.decision,
                        skarn_decision::GrantDecision::AllowOnce
                            | skarn_decision::GrantDecision::AllowSession
                    ) || matches!(entry.decision, skarn_decision::GrantDecision::AllowProject)
                        && entry.max_risk >= skarn_decision::RiskLevel::High)
                })
                .collect();
        self.agent.scoped_grants = skarn_decision::ScopedPolicyStore::load_persisted(filtered)
            .entries()
            .to_vec();
    }

    /// Load, falling back to defaults on any error while keeping the error
    /// for the caller to toast. The one-call version of
    /// `match Settings::load() { Ok(s) => (s, None), Err(e) => (Settings::default(), Some(e)) }`.
    pub fn load_or_default() -> (Settings, Option<SkarnError>) {
        match Settings::load() {
            Ok(settings) => (settings, None),
            Err(err) => (Settings::default(), Some(err)),
        }
    }

    /// Save to `%APPDATA%\skarn\settings.json` (atomic).
    pub fn save(&self) -> Result<(), SkarnError> {
        self.save_to(&Settings::default_path())
    }

    /// Save to an explicit path, atomically: create parent dirs if needed,
    /// write and sync a sibling temporary file, and atomically replace `path`.
    /// No temp file is left behind on failure.
    pub fn save_to(&self, path: &Path) -> Result<(), SkarnError> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| SkarnError::Config(format!("failed to serialize settings: {e}")))?;
        write_atomic(path, json.as_bytes())
    }

    /// `%APPDATA%\skarn\settings.json` (PLAN.md §7). Honors
    /// [`SETTINGS_DIR_ENV`] as an override. When neither is set this returns
    /// the relative fallback `skarn/settings.json` rather than panic;
    /// [`Settings::load`] / [`Settings::save`] route through
    /// [`settings_dir`] and error cleanly instead of ever writing there.
    pub fn default_path() -> PathBuf {
        match settings_dir() {
            Ok(dir) => dir.join(SETTINGS_FILE_NAME),
            Err(_) => PathBuf::from(CONFIG_DIR).join(SETTINGS_FILE_NAME),
        }
    }

    /// The directory holding `settings.json`:
    /// `$SKARN_SETTINGS_DIR` (or legacy fallback) if set, else `%APPDATA%\skarn`. Errors
    /// cleanly when APPDATA is not set and no override is configured.
    pub fn settings_dir() -> Result<PathBuf, SkarnError> {
        settings_dir()
    }
}

/// Read `path` without ever modifying or wiping it (used for read-only legacy fallback).
fn load_from_readonly(path: &Path) -> Result<Option<Settings>, SkarnError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(SkarnError::Io(e)),
    };
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| SkarnError::Config(format!("settings file is not valid JSON: {e}")))?;
    let version = value
        .get("_v")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if version != u64::from(SCHEMA_VERSION) {
        return Err(SkarnError::Config(format!(
            "settings schema version {version} is unsupported"
        )));
    }
    let mut settings: Settings = serde_json::from_value(value)
        .map_err(|e| SkarnError::Config(format!("settings file does not match the schema: {e}")))?;
    settings.sanitize_scoped_grants();
    settings.plane_binaries.sanitize();
    settings.plane_install_root =
        sanitize_plane_install_root(settings.plane_install_root.as_deref());
    settings.last_execution_plane =
        sanitize_last_execution_plane(settings.last_execution_plane.as_deref());
    Ok(Some(settings))
}

/// Load settings from `new_path`, falling back read-only to `old_path` if `new_path` is absent.
pub fn load_from_with_legacy_fallback(
    new_path: &Path,
    old_path: Option<&Path>,
) -> Result<Settings, SkarnError> {
    if new_path.exists() {
        return Settings::load_from(new_path);
    }
    if let Some(legacy) = old_path {
        if let Some(settings) = load_from_readonly(legacy)? {
            return Ok(settings);
        }
    }
    Ok(Settings::default())
}

/// Persist `bytes` to `path` atomically: create missing parent directories,
/// write and sync a sibling temporary file in the same directory, and perform
/// a replace-safe atomic replacement of `path`. Temporary files are cleaned up
/// automatically on failure.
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

    let mut temp = tempfile::Builder::new()
        .prefix(".skarn-tmp-")
        .tempfile_in(parent)?;
    temp.as_file_mut().write_all(bytes)?;
    temp.as_file().sync_all()?;

    let mut pending = temp;
    for attempt in 0..4 {
        match pending.persist(path) {
            Ok(_) => return Ok(()),
            Err(err) => {
                // On Windows, transient sharing violations from AV/indexers can occur on replace.
                let is_sharing_violation = err.error.raw_os_error() == Some(32);
                if is_sharing_violation && attempt < 3 {
                    pending = err.file;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                }
                return Err(SkarnError::Io(err.error));
            }
        }
    }
    unreachable!("loop returns on Ok or Err")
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
pub(crate) fn resolve_env_pair(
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
            std::fs::copy(&src_path, &dst_path)?;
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
#[cfg_attr(not(windows), allow(dead_code))]
fn settings_dir_from(
    override_dir: Option<String>,
    appdata: Option<String>,
) -> Result<PathBuf, SkarnError> {
    // Test / embedding override wins over %APPDATA%.
    if let Some(dir) = override_dir {
        if !dir.trim().is_empty() {
            return Ok(PathBuf::from(dir));
        }
    }
    appdata
        .map(|base| Path::new(&base).join(CONFIG_DIR))
        .ok_or_else(|| {
            SkarnError::Config(format!(
                "the APPDATA environment variable is not set; cannot locate the {CONFIG_DIR} settings directory"
            ))
        })
}

/// Pure XDG config directory resolver for non-Windows hosts (parameterized for tests).
#[cfg_attr(windows, allow(dead_code))]
fn settings_dir_from_xdg(
    override_dir: Option<String>,
    xdg_config_home: Option<String>,
    home: Option<String>,
) -> Result<PathBuf, SkarnError> {
    if let Some(dir) = override_dir {
        if !dir.trim().is_empty() {
            return Ok(PathBuf::from(dir));
        }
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

fn settings_dir() -> Result<PathBuf, SkarnError> {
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

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    /// A unique temp directory per test (tests run in parallel threads; env
    /// vars are process-global, so the path-parameterized API is used
    /// instead of mutating APPDATA).
    pub(crate) fn temp_settings_dir(label: &str) -> PathBuf {
        let n = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "skarn-settings-test-{label}-{}-{}",
            std::process::id(),
            n
        ))
    }

    #[test]
    fn defaults_match_the_schema_doc() {
        let s = Settings::default();
        assert_eq!(s.version, 1);
        assert_eq!(s.editor.font_family, "JetBrains Mono");
        assert_eq!(s.editor.font_size, 14);
        assert_eq!(s.editor.tab_size, 4);
        assert!(s.editor.line_numbers);
        assert!(!s.editor.minimap);
        assert!(!s.editor.word_wrap);
        assert_eq!(s.ui.theme, "skarn-dark");
        assert_eq!(s.ui.sidebar_width, 240);
        assert_eq!(s.ui.chat_sidebar_width, 360);
        assert_eq!(s.lsp.rust_analyzer_path, None);
        assert_eq!(s.lsp.typescript_server_path, None);
        assert!(s.lsp.rust_analyzer_args.is_empty());
        assert!(s.lsp.typescript_server_args.is_empty());
        assert!(s.lsp.enabled, "language servers default on");
        assert_eq!(s.skarn.base_url, "");
        assert_eq!(s.skarn.active_model, None);
        assert!(s.skarn.disabled_providers.is_empty());
        assert_eq!(s.keybinds.command_palette, "Ctrl+Shift+P");
        assert_eq!(s.keybinds.fuzzy_find, "Ctrl+P");
        assert_eq!(s.keybinds.toggle_chat, "Ctrl+L");
        assert_eq!(s.keybinds.save, "Ctrl+S");
        assert!(!s.ui.reduce_motion);
        assert_eq!(s.agent.brave_search_api_key, None);
    }

    /// The UI theme is one persisted string shared by the egui app and the
    /// Tauri shell. The light theme is a real palette selection, not a
    /// display-only alias, so it must survive a save/load cycle verbatim.
    #[test]
    fn ui_theme_round_trips_light_and_every_accepted_spelling() {
        let dir = temp_settings_dir("ui-theme-round-trip");
        let path = dir.join(SETTINGS_FILE_NAME);

        for theme in ["skarn-dark", "dark", "space-black", "light", "system"] {
            let mut settings = Settings::default();
            settings.ui.theme = theme.to_owned();
            settings.save_to(&path).expect("save theme");

            let loaded = Settings::load_from(&path).expect("load theme");
            assert_eq!(loaded.ui.theme, theme, "theme {theme} must round-trip");
            // The file keeps the exact Rust spelling, not a resolved alias.
            let text = std::fs::read_to_string(&path).expect("read settings");
            assert!(text.contains(&format!(r#""theme": "{theme}""#)));
        }

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn round_trip_save_then_load_is_equal() {
        let dir = temp_settings_dir("round-trip");
        let path = dir.join(SETTINGS_FILE_NAME);
        let mut settings = Settings::default();
        settings.editor.font_size = 18;
        settings.lsp.rust_analyzer_path = Some("C:/tools/rust-analyzer.exe".into());
        settings.lsp.rust_analyzer_args = vec!["--log-file".into(), "ra.log".into()];
        settings.lsp.typescript_server_args = vec!["--stdio".into()];
        settings.lsp.enabled = false;
        settings.skarn.active_model = Some("glm-5.3".into());
        // Phase 5d: the agent Brave key and the reduced-motion flag.
        settings.agent.brave_search_api_key = Some("brave-test-key".into());
        settings.ui.reduce_motion = true;

        settings.save_to(&path).expect("save");
        assert!(path.is_file(), "settings file must exist after save");
        // Atomic write: no temp file left behind.
        assert!(!dir.join("settings.json.tmp").is_file());

        let loaded = Settings::load_from(&path).expect("load");
        assert_eq!(loaded, settings);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// P1 settings slice: the editor preferences and all four keybinds
    /// round-trip through the real file, preserving every other section.
    #[test]
    fn editor_preferences_and_keybinds_round_trip() {
        let dir = temp_settings_dir("editor-keybinds");
        let path = dir.join(SETTINGS_FILE_NAME);
        let mut settings = Settings::default();
        settings.editor.font_size = 20;
        settings.editor.tab_size = 2;
        settings.editor.word_wrap = true;
        settings.keybinds.save = "Ctrl+Alt+S".into();
        settings.keybinds.fuzzy_find = "Ctrl+Shift+F".into();
        settings.keybinds.command_palette = "F2".into();
        settings.keybinds.toggle_chat = "Alt+L".into();
        settings.ui.reduce_motion = true;
        settings.ui.theme = "light".into();

        settings.save_to(&path).expect("save");
        let loaded = Settings::load_from(&path).expect("load");
        assert_eq!(loaded, settings);
        assert_eq!(loaded.editor.font_size, 20);
        assert_eq!(loaded.editor.tab_size, 2);
        assert!(loaded.editor.word_wrap);
        assert_eq!(loaded.keybinds.save, "Ctrl+Alt+S");
        assert_eq!(loaded.keybinds.fuzzy_find, "Ctrl+Shift+F");
        assert_eq!(loaded.keybinds.command_palette, "F2");
        assert_eq!(loaded.keybinds.toggle_chat, "Alt+L");
        // Unrelated sections survive the whole-file rewrite.
        assert_eq!(loaded.agent.max_iterations, 100);
        assert_eq!(loaded.layout, LayoutSettings::default());

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains(r#""font_size": 20"#));
        assert!(text.contains(r#""word_wrap": true"#));
        assert!(text.contains(r#""save": "Ctrl+Alt+S""#));

        let _ = std::fs::remove_dir_all(dir);
    }

    /// The published validation ranges are the documented ones and do not
    /// overlap inverted (the desktop uses them for every patch).
    #[test]
    fn editor_range_constants_are_sane() {
        assert_eq!((EDITOR_FONT_SIZE_MIN, EDITOR_FONT_SIZE_MAX), (8, 32));
        assert_eq!((EDITOR_TAB_SIZE_MIN, EDITOR_TAB_SIZE_MAX), (1, 8));
        assert!((EDITOR_FONT_SIZE_MIN..=EDITOR_FONT_SIZE_MAX).contains(&14));
        assert!((EDITOR_TAB_SIZE_MIN..=EDITOR_TAB_SIZE_MAX).contains(&4));
    }

    #[test]
    fn atomic_write_replaces_existing_file() {
        let dir = temp_settings_dir("atomic-replace");
        let path = dir.join(SETTINGS_FILE_NAME);

        let mut first = Settings::default();
        first.editor.font_size = 20;
        first.save_to(&path).expect("first save");

        let mut second = Settings::default();
        second.editor.font_size = 12;
        second
            .save_to(&path)
            .expect("second save (rename over existing)");

        assert!(
            !dir.join("settings.json.tmp").is_file(),
            "no temp file left behind"
        );
        assert_eq!(
            Settings::load_from(&path).expect("load").editor.font_size,
            12
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn write_atomic_replaces_existing_file_repeatedly_and_cleans_up_on_failure() {
        let dir = temp_settings_dir("write-atomic-repeated");
        let path = dir.join("nested").join("prefs.json");

        for i in 0..10 {
            let payload = format!(r#"{{"revision":{i}}}"#);
            write_atomic(&path, payload.as_bytes()).expect("repeated atomic replace succeeds");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), payload);
        }

        // Failure case (destination is an existing directory): returns error and leaves no temp file.
        let dir_target = dir.join("is-a-dir");
        std::fs::create_dir_all(&dir_target).unwrap();
        assert!(write_atomic(&dir_target, b"{}").is_err());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(".skarn-tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp files leaked: {leftovers:?}");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_creates_missing_directory() {
        let dir = temp_settings_dir("create-dir");
        let path = dir.join("nested").join("deeper").join(SETTINGS_FILE_NAME);
        Settings::default()
            .save_to(&path)
            .expect("save must create the directory");
        assert!(path.is_file());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn partial_file_loads_with_defaults() {
        let dir = temp_settings_dir("partial");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        // Old/partial file: `_v` present, most fields missing.
        std::fs::write(
            &path,
            br#"{"_v":1,"editor":{"font_size":18},"ui":{"theme":"skarn-dark"}}"#,
        )
        .expect("write partial file");

        let s = Settings::load_from(&path).expect("partial file must load");
        assert_eq!(s.version, 1);
        assert_eq!(s.editor.font_size, 18);
        // Everything else falls back to the documented defaults.
        assert_eq!(s.editor.font_family, "JetBrains Mono");
        assert_eq!(s.editor.tab_size, 4);
        assert!(s.editor.line_numbers);
        assert_eq!(s.ui.sidebar_width, 240);
        assert_eq!(s.skarn.base_url, "");
        assert_eq!(s.keybinds.save, "Ctrl+S");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// `skarn.disabled_providers` is additive: a pre-feature file (no key)
    /// loads with an empty list, and a file that sets it round-trips.
    #[test]
    fn disabled_providers_default_empty_and_round_trip() {
        assert!(Settings::default().skarn.disabled_providers.is_empty());

        let dir = temp_settings_dir("disabled-providers");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"skarn":{"base_url":"https://api.openai.com/v1"}}"#,
        )
        .expect("write pre-feature file");
        let s = Settings::load_from(&path).expect("pre-feature file must load");
        assert!(s.skarn.disabled_providers.is_empty());

        let mut s = s;
        s.skarn.disabled_providers = vec!["deepseek".into(), "ollama".into()];
        s.save_to(&path).expect("save");
        let reloaded = Settings::load_from(&path).expect("reload");
        assert_eq!(
            reloaded.skarn.disabled_providers,
            vec!["deepseek".to_string(), "ollama".to_string()]
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    /// The id list is the Connect modal's preset ids; a typo in either place
    /// must fail this guard rather than silently disabling nothing.
    #[test]
    fn known_provider_ids_match_the_connect_presets() {
        assert_eq!(
            KNOWN_PROVIDER_IDS,
            [
                "anthropic",
                "openai",
                "ollama",
                "custom",
                "deepseek",
                "openrouter",
                "glm"
            ]
        );
        assert!(!is_known_provider("skarn"));
        assert!(is_known_provider("anthropic"));
        assert!(is_known_provider("custom"));
        assert!(!is_known_provider(""));
        assert!(!is_known_provider("ANTHROPIC"), "ids are case-sensitive");
        assert!(!is_known_provider("not-a-provider"));
    }

    /// Phase 5d: a pre-5d settings.json (no `agent.brave_search_api_key`,
    /// no `ui.reduce_motion`) deserializes with `None` / `false`.
    #[test]
    fn pre_5d_file_loads_with_agent_and_motion_defaults() {
        let dir = temp_settings_dir("pre-5d");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"agent":{"max_iterations":3},"ui":{"theme":"skarn-dark"}}"#,
        )
        .expect("write pre-5d file");

        let s = Settings::load_from(&path).expect("pre-5d file must load");
        assert_eq!(s.agent.max_iterations, 3, "the present field survives");
        assert_eq!(s.agent.brave_search_api_key, None);
        assert!(!s.ui.reduce_motion);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Workspace trust is persisted like any other `agent.*` field: a file
    /// without it defaults to untrusted, and an explicit grant survives a
    /// save/load cycle (protocol -> settings.json -> next bootstrap).
    #[test]
    fn agent_workspace_trust_defaults_untrusted_and_round_trips() {
        let dir = temp_settings_dir("agent-workspace-trust");
        let path = dir.join(SETTINGS_FILE_NAME);

        let fresh = Settings::load_from(&path).expect("missing file is defaults");
        assert!(!fresh.agent.workspace_trusted, "first run is untrusted");

        let mut granted = fresh;
        granted.agent.workspace_trusted = true;
        granted.save_to(&path).expect("save trust");

        let reloaded = Settings::load_from(&path).expect("reload trust");
        assert!(reloaded.agent.workspace_trusted);

        let mut revoked = reloaded;
        revoked.agent.workspace_trusted = false;
        revoked.save_to(&path).expect("save revocation");
        assert!(!Settings::load_from(&path).unwrap().agent.workspace_trusted);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Phase Z2 (§10): `LayoutSettings::default()` equals the protocol §1.1
    /// values exactly (240 / 360-closed / 200-closed) — the divergence guard
    /// between the serde defaults, the `Default` impl, and the §1.1 constants
    /// (tokens.css intentionally carries no region values).
    #[test]
    fn layout_settings_default_equals_the_protocol_constants() {
        let layout = LayoutSettings::default();
        assert_eq!(
            layout.primary_sidebar_width_px,
            skarn_protocol::PRIMARY_SIDEBAR_DEFAULT_PX
        );
        assert_eq!(
            layout.agent_dock_width_px,
            skarn_protocol::AGENT_DOCK_DEFAULT_PX
        );
        assert!(!layout.agent_dock_open, "agent dock closed first-run");
        assert_eq!(
            layout.bottom_dock_height_px,
            skarn_protocol::BOTTOM_DOCK_DEFAULT_PX
        );
        assert!(!layout.bottom_dock_open, "bottom dock closed first-run");
        assert_eq!(layout.bottom_view, skarn_protocol::SurfaceId::Terminal);
        assert_eq!(layout.editor_splits, skarn_protocol::EDITOR_SPLITS_MIN);
        assert_eq!(layout.activity_view, skarn_protocol::SurfaceId::Files);
        assert!(layout.primary_sidebar_open, "sidebar open first-run");
        // The table, verbatim, so a constant drift fails here too.
        assert_eq!(layout.primary_sidebar_width_px, 240.0);
        assert_eq!(layout.agent_dock_width_px, 360.0);
        assert_eq!(layout.bottom_dock_height_px, 200.0);
    }

    /// Phase Z2 (§10): the `layout` section round-trips through the file, and
    /// a save preserves all other sections.
    #[test]
    fn layout_section_round_trips_and_preserves_other_sections() {
        let dir = temp_settings_dir("z2-round-trip");
        let path = dir.join(SETTINGS_FILE_NAME);

        let mut settings = Settings::default();
        settings.editor.font_size = 18;
        settings.agent.max_iterations = 7;
        settings.ui.reduce_motion = true;
        settings.layout = LayoutSettings {
            primary_sidebar_width_px: 411.5,
            agent_dock_width_px: 500.25,
            agent_dock_open: true,
            bottom_dock_height_px: 640.0,
            bottom_dock_open: true,
            bottom_view: skarn_protocol::SurfaceId::Problems,
            editor_splits: 2,
            activity_view: skarn_protocol::SurfaceId::Git,
            primary_sidebar_open: false,
        };

        settings.save_to(&path).expect("save");
        let loaded = Settings::load_from(&path).expect("load");
        assert_eq!(loaded.layout, settings.layout, "layout round-trips");
        assert_eq!(loaded.editor.font_size, 18, "editor section survives");
        assert_eq!(loaded.agent.max_iterations, 7, "agent section survives");
        assert!(loaded.ui.reduce_motion, "ui section survives");
        assert_eq!(loaded.keybinds.toggle_chat, "Ctrl+L", "keybinds survive");

        // The on-disk spellings are the protocol's wire names.
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains(r#""bottom_view": "problems""#));
        assert!(text.contains(r#""activity_view": "git""#));

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Phase Z2 (§10): the ARCHITECTURE.md §8.1 example file (no `layout`
    /// key) loads unchanged with the §1.1 layout defaults.
    #[test]
    fn pre_z2_architect_example_file_loads_with_layout_defaults() {
        let dir = temp_settings_dir("z2-pre-z2-file");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            concat!(
                r#"{
  "_v": 1,
  "editor": {
    "font_family": "JetBrains Mono",
    "font_size": 14,
    "tab_size": 4,
    "line_numbers": true,
    "minimap": false,
    "word_wrap": false
  },
  "ui": {
    "theme": "selora-dark","#, // skarn-v1-migration-compat
                r#"
    "sidebar_width": 240,
    "chat_sidebar_width": 360
  },
  "lsp": {
    "rust_analyzer_path": null,
    "typescript_server_path": null
  },
  "selora": {"#, // skarn-v1-migration-compat
                r#"
    "base_url": "https://api.openai.com/v1",
    "active_model": null
  },
  "keybinds": {
    "command_palette": "Ctrl+Shift+P",
    "fuzzy_find": "Ctrl+P",
    "toggle_chat": "Ctrl+L",
    "save": "Ctrl+S"
  }
}"#,
            ),
        )
        .expect("write pre-Z2 file");

        let s = Settings::load_from(&path).expect("pre-Z2 file must load");
        assert_eq!(s.layout, LayoutSettings::default());
        assert_eq!(s.ui.sidebar_width, 240, "legacy egui keys untouched");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Phase Z2: a partial `layout` section fills the missing fields with the
    /// serde defaults (the additive-sections compatibility mechanism §4.2
    /// cites, settings.rs' own §6 header note).
    #[test]
    fn partial_layout_section_loads_with_defaults() {
        let dir = temp_settings_dir("z2-partial-layout");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"primary_sidebar_width_px":300.0,"agent_dock_open":true}}"#,
        )
        .expect("write partial layout file");

        let s = Settings::load_from(&path).expect("partial layout must load");
        assert_eq!(s.layout.primary_sidebar_width_px, 300.0);
        assert!(s.layout.agent_dock_open, "the present field survives");
        assert_eq!(s.layout.agent_dock_width_px, 360.0);
        assert_eq!(s.layout.bottom_dock_height_px, 200.0);
        assert!(!s.layout.bottom_dock_open);
        assert_eq!(s.layout.activity_view, skarn_protocol::SurfaceId::Files);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Phase Z2: the protocol conversions are field-for-field in both
    /// directions (the §4.5 `LayoutStore` seam's building blocks).
    #[test]
    fn layout_settings_and_layout_dto_convert_losslessly() {
        let settings = LayoutSettings {
            primary_sidebar_width_px: 411.5,
            agent_dock_width_px: 500.25,
            agent_dock_open: true,
            bottom_dock_height_px: 640.0,
            bottom_dock_open: true,
            bottom_view: skarn_protocol::SurfaceId::Terminal,
            editor_splits: 4,
            activity_view: skarn_protocol::SurfaceId::Search,
            primary_sidebar_open: false,
        };
        let dto: skarn_protocol::LayoutDto = settings.clone().into();
        let back: LayoutSettings = dto.into();
        assert_eq!(settings, back);
    }

    #[test]
    fn persisted_legacy_surfaces_normalize_on_load() {
        let dir = temp_settings_dir("z2-legacy-surfaces");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"activity_view":"problems","bottom_view":"output"}}"#,
        )
        .expect("write legacy layout");

        let s = Settings::load_from(&path).expect("legacy layout loads cleanly");
        assert_eq!(s.layout.activity_view, skarn_protocol::SurfaceId::Files);
        assert_eq!(s.layout.bottom_view, skarn_protocol::SurfaceId::Terminal);

        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"activity_view":"settings","bottom_view":"terminal_placeholder"}}"#,
        )
        .expect("write legacy placeholder layout");
        let s2 = Settings::load_from(&path).expect("legacy placeholder layout loads cleanly");
        assert_eq!(s2.layout.activity_view, skarn_protocol::SurfaceId::Files);
        assert_eq!(s2.layout.bottom_view, skarn_protocol::SurfaceId::Terminal);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_file_returns_defaults() {
        let dir = temp_settings_dir("missing");
        let path = dir.join(SETTINGS_FILE_NAME);
        let s = Settings::load_from(&path).expect("missing file = first run = defaults");
        assert_eq!(s, Settings::default());
        assert!(!path.exists(), "load must not create the file");
    }

    #[test]
    fn version_mismatch_wipes_and_errors() {
        let dir = temp_settings_dir("version-wipe");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(&path, br#"{"_v":2,"editor":{"font_size":99}}"#).expect("write v2 file");

        let err = Settings::load_from(&path).expect_err("v2 must be rejected");
        assert!(
            matches!(&err, SkarnError::Config(m) if m.contains("wiped")),
            "expected a toast-able Config error, got: {err:?}"
        );

        // Wiped: the file on disk is now the defaults, with `_v: 1`.
        let reloaded = Settings::load_from(&path).expect("reload after wipe");
        assert_eq!(reloaded, Settings::default());
        let text = std::fs::read_to_string(&path).expect("file rewritten");
        assert!(text.contains("\"_v\": 1"));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn file_without_version_is_wiped() {
        let dir = temp_settings_dir("no-version");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(&path, br#"{"editor":{"font_size":99}}"#).expect("write versionless file");

        assert!(Settings::load_from(&path).is_err());
        assert_eq!(
            Settings::load_from(&path).expect("reload"),
            Settings::default()
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_json_errors_cleanly() {
        let dir = temp_settings_dir("bad-json");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(&path, b"{ not json").expect("write garbage");

        let err = Settings::load_from(&path).expect_err("garbage must error");
        assert!(matches!(err, SkarnError::Config(_)), "got: {err:?}");
        // The garbage file is left in place (it is not a version mismatch).
        assert!(path.is_file());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pre_phase5_file_loads_with_agent_defaults() {
        // A Phase 4 settings.json has no `agent` key — it must load with
        // the §17.3/§17.5 defaults, not error.
        let dir = temp_settings_dir("pre-phase5");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let json = serde_json::json!({
            "_v": SCHEMA_VERSION,
            "editor": { "font_size": 15 },
            "skarn": { "base_url": "https://api.openai.com/v1" }
        });
        std::fs::write(&path, serde_json::to_string(&json).unwrap()).expect("write");

        let settings = Settings::load_from(&path).expect("load");
        assert_eq!(settings.editor.font_size, 15);
        assert_eq!(settings.agent.max_iterations, 100);
        assert_eq!(settings.agent.max_turn_secs, 600);
        assert!((settings.agent.max_cost_usd - 1.0).abs() < f64::EPSILON);
        #[cfg(windows)]
        assert_eq!(settings.agent.shell, "powershell");
        #[cfg(not(windows))]
        assert_eq!(settings.agent.shell, "");
        assert!(settings
            .agent
            .auto_approve_commands
            .contains(&"cargo check".to_owned()));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_appdata_errors_cleanly() {
        // The pure resolver: no override, no APPDATA → a Config error, not a
        // panic and not a silently-wrong path.
        let err = settings_dir_from(None, None).expect_err("no APPDATA must error");
        assert!(
            matches!(err, SkarnError::Config(ref m) if m.contains("APPDATA")),
            "got: {err:?}"
        );
        // ...and with APPDATA set, the documented directory resolves.
        let dir =
            settings_dir_from(None, Some(r"C:\Users\x\AppData\Roaming".into())).expect("resolves");
        assert_eq!(
            dir,
            PathBuf::from(r"C:\Users\x\AppData\Roaming").join(CONFIG_DIR)
        );
        // The override wins over APPDATA.
        let overridden =
            settings_dir_from(Some(r"C:\tmp\sandbox".into()), Some(r"C:\Users\x".into()))
                .expect("override resolves");
        assert_eq!(overridden, PathBuf::from(r"C:\tmp\sandbox"));
    }

    #[test]
    fn xdg_config_dir_resolution_precedence_and_errors_cleanly() {
        let err = settings_dir_from_xdg(None, None, None).expect_err("missing env must error");
        assert!(matches!(err, SkarnError::Config(ref m) if m.contains("XDG_CONFIG_HOME")));

        let from_home = settings_dir_from_xdg(None, Some("   ".into()), Some("/home/dev".into()))
            .expect("falls back to HOME/.config");
        assert_eq!(
            from_home,
            Path::new("/home/dev").join(".config").join(CONFIG_DIR)
        );

        let from_xdg = settings_dir_from_xdg(
            None,
            Some("/tmp/xdg-config".into()),
            Some("/home/dev".into()),
        )
        .expect("XDG_CONFIG_HOME wins over HOME");
        assert_eq!(from_xdg, Path::new("/tmp/xdg-config").join(CONFIG_DIR));

        let from_override = settings_dir_from_xdg(
            Some("/tmp/override".into()),
            Some("/tmp/xdg-config".into()),
            Some("/home/dev".into()),
        )
        .expect("override wins over XDG");
        assert_eq!(from_override, PathBuf::from("/tmp/override"));
    }

    #[test]
    fn load_or_default_keeps_the_toastable_error() {
        let dir = temp_settings_dir("load-or-default");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join(SETTINGS_FILE_NAME), br#"{"_v":7}"#).expect("write v7 file");

        // load_or_default routes through load()/default_path(); point it at
        // the temp dir via the documented env override, then restore. No
        // other test in this crate reads the env var (they use load_from /
        // save_to), so the window is race-free.
        std::env::set_var(SETTINGS_DIR_ENV, &dir);
        let out = Settings::load_or_default();
        std::env::remove_var(SETTINGS_DIR_ENV);

        assert_eq!(out.0, Settings::default());
        assert!(
            out.1.is_some(),
            "the wipe error must be surfaced for toasting"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn serde_alias_legacy_deserializes_and_writes_skarn() {
        // skarn-v1-migration-compat
        let dir = temp_settings_dir("serde-alias-selora"); // skarn-v1-migration-compat
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let legacy_json = serde_json::json!({
            "_v": SCHEMA_VERSION,
            "selora": { // skarn-v1-migration-compat
                "base_url": "https://api.openai.com/v1",
                "active_model": "m",
                "disabled_providers": ["ollama"]
            }
        });
        std::fs::write(&path, serde_json::to_string_pretty(&legacy_json).unwrap()).expect("write");

        let loaded = Settings::load_from(&path).expect("legacy selora root key loads"); // skarn-v1-migration-compat
        assert_eq!(loaded.skarn.base_url, "https://api.openai.com/v1");
        assert_eq!(loaded.skarn.active_model.as_deref(), Some("m"));
        assert_eq!(loaded.skarn.disabled_providers, vec!["ollama".to_string()]);

        loaded.save_to(&path).expect("resave");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
        assert!(
            saved.get("skarn").is_some(),
            "saved JSON must contain skarn root key"
        );
        let legacy_missing = saved.get("selora").is_none(); // skarn-v1-migration-compat
        assert!(legacy_missing, "saved JSON must omit legacy root key");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn settings_dir_migrates_once_and_writes_marker() {
        let root = temp_settings_dir("dir-migrate-once");
        let old_dir = root.join(LEGACY_CONFIG_DIR);
        let new_dir = root.join(CONFIG_DIR);
        std::fs::create_dir_all(old_dir.join("hot-exit")).expect("mkdir old");
        std::fs::write(old_dir.join(SETTINGS_FILE_NAME), br#"{"_v":1}"#).expect("settings");
        std::fs::write(old_dir.join("agent-preferences.json"), br#"{"revision":2}"#)
            .expect("prefs");
        std::fs::write(
            old_dir.join("hot-exit").join("buf.json"),
            br#"{"text":"hi"}"#,
        )
        .expect("hot");
        std::fs::write(old_dir.join(".api_key"), b"sk-test").expect("api key");

        let migrated = migrate_legacy_settings_dir(&old_dir, &new_dir).expect("migrate");
        assert!(migrated);
        assert!(new_dir.join(SETTINGS_FILE_NAME).is_file());
        assert!(new_dir.join("agent-preferences.json").is_file());
        assert!(new_dir.join("hot-exit").join("buf.json").is_file());
        assert!(new_dir.join(".api_key").is_file());
        let marker: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(new_dir.join(MIGRATION_MARKER_FILE)).expect("marker"),
        )
        .expect("marker json");
        assert_eq!(marker["migrated_from"], "selora-ide"); // skarn-v1-migration-compat
        assert!(marker["migrated_at_unix_secs"].as_u64().is_some());
        // Old dir remains intact as read-only fallback.
        assert!(old_dir.join(SETTINGS_FILE_NAME).is_file());

        // Second run is idempotent.
        let second = migrate_legacy_settings_dir(&old_dir, &new_dir).expect("second run");
        assert!(!second);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn settings_dir_migration_skips_when_old_missing_and_preserves_existing_new() {
        let root = temp_settings_dir("dir-migrate-skip");
        let missing_old = root.join("missing-old");
        let new_dir_a = root.join("new-a");
        assert!(!migrate_legacy_settings_dir(&missing_old, &new_dir_a).expect("missing old ok"));
        assert!(!new_dir_a.exists());

        let old_dir = root.join(LEGACY_CONFIG_DIR);
        let new_dir_b = root.join(CONFIG_DIR);
        std::fs::create_dir_all(&old_dir).expect("mkdir old");
        std::fs::create_dir_all(&new_dir_b).expect("mkdir new");
        std::fs::write(
            old_dir.join(SETTINGS_FILE_NAME),
            br#"{"_v":1,"editor":{"font_size":12}}"#,
        )
        .expect("old settings");
        std::fs::write(
            new_dir_b.join(SETTINGS_FILE_NAME),
            br#"{"_v":1,"editor":{"font_size":20}}"#,
        )
        .expect("new settings");

        assert!(!migrate_legacy_settings_dir(&old_dir, &new_dir_b).expect("skip existing"));
        let loaded = Settings::load_from(&new_dir_b.join(SETTINGS_FILE_NAME)).expect("load");
        assert_eq!(
            loaded.editor.font_size, 20,
            "existing new settings must never be overwritten"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn settings_load_falls_back_read_only_when_new_missing() {
        let root = temp_settings_dir("load-readonly-fallback");
        let old_dir = root.join(LEGACY_CONFIG_DIR);
        let new_dir = root.join(CONFIG_DIR);
        std::fs::create_dir_all(&old_dir).expect("mkdir old");
        let old_path = old_dir.join(SETTINGS_FILE_NAME);
        let new_path = new_dir.join(SETTINGS_FILE_NAME);
        let raw = r#"{"_v":1,"editor":{"font_size":19},"selora":{"base_url":"https://legacy.example/v1"}}"#; // skarn-v1-migration-compat
        std::fs::write(&old_path, raw).expect("write old");

        let loaded =
            load_from_with_legacy_fallback(&new_path, Some(&old_path)).expect("fallback load");
        assert_eq!(loaded.editor.font_size, 19);
        assert_eq!(loaded.skarn.base_url, "https://legacy.example/v1");
        assert!(
            !new_path.exists(),
            "read-only fallback must not fabricate new file"
        );
        assert_eq!(
            std::fs::read_to_string(&old_path).expect("old unchanged"),
            raw,
            "old dir must remain untouched"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn env_override_prefers_skarn_and_falls_back_to_legacy() {
        // skarn-v1-migration-compat
        let resolved = resolve_env_pair(
            Some("C:\\skarn-dir".into()),
            Some("C:\\selora-dir".into()), // skarn-v1-migration-compat
            SETTINGS_DIR_ENV,
            LEGACY_SETTINGS_DIR_ENV,
        );
        assert_eq!(
            resolved,
            Some(("C:\\skarn-dir".into(), SETTINGS_DIR_ENV)),
            "SKARN_SETTINGS_DIR must win over SELORA_SETTINGS_DIR" // skarn-v1-migration-compat
        );

        let fallback = resolve_env_pair(
            None,
            Some("C:\\selora-dir".into()), // skarn-v1-migration-compat
            SETTINGS_DIR_ENV,
            LEGACY_SETTINGS_DIR_ENV,
        );
        assert_eq!(
            fallback,
            Some(("C:\\selora-dir".into(), LEGACY_SETTINGS_DIR_ENV)), // skarn-v1-migration-compat
            "SELORA_SETTINGS_DIR must work as fallback"               // skarn-v1-migration-compat
        );
    }

    #[test]
    fn agent_settings_local_only_and_scoped_grant_ceiling_on_load() {
        let dir = temp_settings_dir("scoped-grants-ceiling");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{
                "_v": 1,
                "agent": {
                    "local_only": true,
                    "scoped_grants": [
                        {
                            "action_class": "file_edit",
                            "target_pattern": "src/*",
                            "decision": "allow_project",
                            "max_risk": "medium"
                        },
                        {
                            "action_class": "file_delete",
                            "target_pattern": "*",
                            "decision": "allow_project",
                            "max_risk": "high"
                        },
                        {
                            "action_class": "command_gated",
                            "target_pattern": "*",
                            "decision": "allow_session",
                            "max_risk": "critical"
                        },
                        {
                            "action_class": "command_gated",
                            "target_pattern": "rm -rf *",
                            "decision": "deny_project",
                            "max_risk": "critical"
                        }
                    ]
                }
            }"#,
        )
        .expect("write");

        let loaded = Settings::load_from(&path).expect("load");
        assert!(loaded.agent.local_only);
        assert_eq!(loaded.agent.scoped_grants.len(), 2);
        assert_eq!(
            loaded.agent.scoped_grants[0].decision,
            skarn_decision::GrantDecision::AllowProject
        );
        assert_eq!(
            loaded.agent.scoped_grants[0].max_risk,
            skarn_decision::RiskLevel::Medium
        );
        assert_eq!(
            loaded.agent.scoped_grants[1].decision,
            skarn_decision::GrantDecision::DenyProject
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn provider_models_default_empty_and_round_trip() {
        let dir = temp_settings_dir("provider-models-round-trip");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"skarn":{"base_url":"https://openrouter.ai/api/v1"}}"#,
        )
        .expect("write");

        let mut loaded = Settings::load_from(&path).expect("load legacy file");
        assert!(loaded.skarn.provider_models.is_empty());

        loaded.skarn.provider_models.insert(
            "openrouter".to_owned(),
            ProviderHarnessConfig {
                enabled_models: vec!["z-ai/glm-5.3-flash".into(), "custom/model-a".into()],
                custom_models: vec!["custom/model-a".into()],
            },
        );
        loaded.skarn.provider_models.insert(
            "custom".to_owned(),
            ProviderHarnessConfig {
                enabled_models: Vec::new(),
                custom_models: vec!["nvidia/nemotron-3.5-super".into()],
            },
        );
        loaded.save_to(&path).expect("save");

        let reloaded = Settings::load_from(&path).expect("reload");
        assert_eq!(reloaded.skarn.provider_models, loaded.skarn.provider_models);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn startup_mode_serde_round_trip_and_legacy_settings_defaults() {
        assert_eq!(StartupMode::default(), StartupMode::EditorSplit);
        for (variant, expected_json) in [
            (StartupMode::AgentsStandalone, r#""agents_standalone""#),
            (StartupMode::EditorOnly, r#""editor_only""#),
            (StartupMode::EditorSplit, r#""editor_split""#),
            (StartupMode::Both, r#""both""#),
            (StartupMode::RestoreLast, r#""restore_last""#),
        ] {
            let serialized = serde_json::to_string(&variant).expect("serialize StartupMode");
            assert_eq!(serialized, expected_json);
            let parsed: StartupMode =
                serde_json::from_str(&serialized).expect("deserialize StartupMode");
            assert_eq!(parsed, variant);
        }

        let dir = temp_settings_dir("startup-mode-legacy-defaults");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(&path, br#"{"_v":1,"editor":{"font_size":16}}"#).expect("write legacy");

        let mut loaded = Settings::load_from(&path).expect("load legacy settings.json");
        assert_eq!(loaded.startup_mode, StartupMode::EditorSplit);
        assert_eq!(loaded.last_active_surface, "editor");
        assert!(!loaded.keep_running_in_tray);

        loaded.startup_mode = StartupMode::AgentsStandalone;
        loaded.last_active_surface = "agents".into();
        loaded.keep_running_in_tray = true;
        loaded.save_to(&path).expect("save updated settings");

        let reloaded = Settings::load_from(&path).expect("reload updated settings");
        assert_eq!(reloaded.startup_mode, StartupMode::AgentsStandalone);
        assert_eq!(reloaded.last_active_surface, "agents");
        assert!(reloaded.keep_running_in_tray);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn trusted_workspaces_normalize_strip_verbatim_dedupe_and_round_trip() {
        let dir = temp_settings_dir("trusted-workspaces");
        let ws = dir.join("proj-alpha");
        std::fs::create_dir_all(&ws).expect("mkdir proj-alpha");
        let settings_path = dir.join(SETTINGS_FILE_NAME);

        let mut settings = Settings::default();
        assert!(settings.trusted_workspaces.is_empty());
        assert!(!settings.is_workspace_trusted(&ws));
        assert_eq!(
            settings.agent.default_permission_mode,
            skarn_decision::PermissionMode::Review
        );

        let normalized = settings.trust_workspace(&ws);
        assert!(
            !normalized.to_string_lossy().starts_with(r"\\?\"),
            "normalized trusted path must strip Windows verbatim prefix: {normalized:?}"
        );
        assert!(settings.is_workspace_trusted(&ws));

        #[cfg(windows)]
        {
            let verbatim = PathBuf::from(format!(r"\\?\{}", normalized.to_string_lossy()));
            assert!(settings.is_workspace_trusted(&verbatim));
            settings.trust_workspace(&verbatim);
            assert_eq!(settings.trusted_workspaces.len(), 1);
        }

        settings.agent.default_permission_mode = skarn_decision::PermissionMode::ReadOnly;
        settings.save_to(&settings_path).expect("save settings");

        let reloaded = Settings::load_from(&settings_path).expect("reload settings");
        assert_eq!(reloaded.trusted_workspaces.len(), 1);
        assert!(reloaded.is_workspace_trusted(&ws));
        assert_eq!(
            reloaded.agent.default_permission_mode,
            skarn_decision::PermissionMode::ReadOnly
        );

        let mut revoked = reloaded;
        assert!(revoked.revoke_workspace_trust(&ws));
        assert!(!revoked.is_workspace_trusted(&ws));
        assert!(!revoked.revoke_workspace_trust(&ws));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plane_binary_overrides_are_backward_compatible_and_round_trip() {
        // Legacy settings.json omitting `plane_binaries` loads with all None.
        let legacy: Settings = serde_json::from_str(r#"{"_v": 1}"#).expect("legacy json");
        assert!(legacy.plane_binaries.is_empty());

        // Round-trip via disk with whitespace trimming and empty-to-None sanitization.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let s = Settings {
            plane_binaries: PlaneBinaryOverrides {
                antigravity: Some("  C:\\custom\\agy.exe  ".into()),
                claude_agent: Some("   ".into()),
                codex: Some("/opt/codex/bin/codex".into()),
                gemini_cli: None,
            },
            ..Default::default()
        };
        s.save_to(&path).expect("save settings");

        let loaded = Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            loaded.plane_binaries.antigravity.as_deref(),
            Some("C:\\custom\\agy.exe")
        );
        assert_eq!(loaded.plane_binaries.claude_agent, None);
        assert_eq!(
            loaded.plane_binaries.codex.as_deref(),
            Some("/opt/codex/bin/codex")
        );
        assert_eq!(loaded.plane_binaries.gemini_cli, None);

        // Clearing all overrides omits `plane_binaries` from serialized JSON.
        let empty_json = serde_json::to_value(Settings::default()).expect("serialize default");
        assert!(empty_json.get("plane_binaries").is_none());
    }

    #[test]
    fn plane_install_root_is_backward_compatible_and_round_trips() {
        // Legacy settings.json omitting `plane_install_root` loads as None.
        let legacy: Settings = serde_json::from_str(r#"{"_v": 1}"#).expect("legacy json");
        assert_eq!(legacy.plane_install_root, None);

        // Default serialization omits `plane_install_root`.
        let empty_json = serde_json::to_value(Settings::default()).expect("serialize default");
        assert!(empty_json.get("plane_install_root").is_none());

        // Round-trip via disk with whitespace trimming.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let s = Settings {
            plane_install_root: Some("  X:\\skarn-tools  ".into()),
            ..Default::default()
        };
        s.save_to(&path).expect("save settings");
        let loaded = Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            loaded.plane_install_root.as_deref(),
            Some("X:\\skarn-tools")
        );

        // Whitespace-only values sanitize to None on load.
        let ws = Settings {
            plane_install_root: Some("   ".into()),
            ..Default::default()
        };
        ws.save_to(&path).expect("save ws settings");
        let reloaded = Settings::load_from(&path).expect("reload ws settings");
        assert_eq!(reloaded.plane_install_root, None);
    }

    #[test]
    fn last_execution_plane_is_backward_compatible_and_round_trips() {
        // Legacy settings.json omitting `last_execution_plane` loads as None without reset.
        let legacy: Settings = serde_json::from_str(r#"{"_v": 1}"#).expect("legacy json");
        assert_eq!(legacy.last_execution_plane, None);
        assert_eq!(legacy.version, SCHEMA_VERSION);

        // Default serialization omits `last_execution_plane`.
        let empty_json = serde_json::to_value(Settings::default()).expect("serialize default");
        assert!(empty_json.get("last_execution_plane").is_none());

        // Round-trip via disk trims whitespace.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let s = Settings {
            last_execution_plane: Some("  antigravity_acp  ".into()),
            ..Default::default()
        };
        s.save_to(&path).expect("save settings");
        let loaded = Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            loaded.last_execution_plane.as_deref(),
            Some("antigravity_acp")
        );

        // Blank or invalid control-char ids sanitize to None without wiping the file.
        for bad in ["   ", "bad\nid"] {
            let invalid = Settings {
                last_execution_plane: Some(bad.into()),
                ..Default::default()
            };
            invalid.save_to(&path).expect("save bad plane");
            let reloaded = Settings::load_from(&path).expect("reload bad plane");
            assert_eq!(reloaded.last_execution_plane, None);
        }
    }
}
