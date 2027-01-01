//! Core `settings.json` sections and their documented defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Defaults (ARCHITECTURE.md §8.1 — every value in the schema's example JSON).
// ---------------------------------------------------------------------------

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
