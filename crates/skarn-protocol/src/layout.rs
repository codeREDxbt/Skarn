use crate::decision::{DecisionProviderConfigPatchDto, DecisionProviderStatusDto};
use crate::ids::ProtocolValidationError;
use crate::plane::PlaneBinaryOverridesDto;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceId {
    Files,
    Search,
    Git,
    Problems,
    Agent,
    /// Phase 8: the Workflows run panel in the primary sidebar.
    Workflows,
    #[serde(alias = "terminal_placeholder")]
    Terminal,
    Decisions,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionId {
    PrimarySidebar,
    AgentDock,
    BottomDock,
}

// ---------------------------------------------------------------------------
// Phase Z2 — shell layout geometry (docs/ui/PHASE_Z2_ARCHITECTURE.md §1.1).
//
// These constants are the single source of truth for region bounds and
// defaults: `bootstrap.layout_constraints` carries the bounds to the frontend
// (no bound is ever a JS literal) and `skarn-settings`' `layout.*` defaults
// delegate to the same constants (§4.2). tokens.css intentionally carries no
// region values for exactly this reason. Sources: bounds 160/480, 240/600 and
// the 400px editor floor from UI_SPEC §2's region table; defaults 240/360/200
// and the closed first-run agent/bottom states from the same table.
// ---------------------------------------------------------------------------

/// Primary sidebar width bounds (UI_SPEC §2).
pub const PRIMARY_SIDEBAR_MIN_PX: f32 = 160.0;
pub const PRIMARY_SIDEBAR_MAX_PX: f32 = 480.0;
/// Primary sidebar stored default (§1.1's table: 240px, open first-run).
pub const PRIMARY_SIDEBAR_DEFAULT_PX: f32 = 240.0;

/// Agent dock width bounds (UI_SPEC §2).
pub const AGENT_DOCK_MIN_PX: f32 = 240.0;
pub const AGENT_DOCK_MAX_PX: f32 = 600.0;
/// Agent dock stored default (§1.1's table: 360px, closed first-run).
pub const AGENT_DOCK_DEFAULT_PX: f32 = 360.0;

/// Bottom dock height bounds. UI_SPEC §2's "min 0" meant *hidden*, which the
/// protocol models as `bottom_dock_open: false`; an open dock gets a usable
/// 120px floor (Z2 decision, §1.1). Rust enforces the static 800px ceiling —
/// the 50%-of-workbench rule is dynamic and cannot be validated in Rust, so
/// the frontend additionally clamps to it before dispatching (§1.1, §2.3).
pub const BOTTOM_DOCK_MIN_PX: f32 = 120.0;
pub const BOTTOM_DOCK_MAX_PX: f32 = 800.0;
/// Bottom dock stored default (§1.1's table: 200px, closed first-run).
pub const BOTTOM_DOCK_DEFAULT_PX: f32 = 200.0;

/// Bottom-dock ceiling as a fraction of the measured workbench height
/// (frontend-side clamp; Rust does not know the webview's workbench height).
pub const BOTTOM_DOCK_MAX_WORKBENCH_RATIO: f32 = 0.5;

/// The editor region never goes below this width (UI_SPEC §2 region ②'s min).
/// A frontend-enforced derived constraint — no protocol validation.
pub const EDITOR_MIN_WIDTH_PX: f32 = 400.0;

/// Resize handle hit-zone width (the brief §6's ≥6px rule).
pub const RESIZE_HIT_ZONE_MIN_PX: f32 = 6.0;

/// Editor split count bounds (UI_SPEC §3.3).
pub const EDITOR_SPLITS_MIN: u8 = 1;
pub const EDITOR_SPLITS_MAX: u8 = 4;

/// The surfaces the primary sidebar can show (region-strict Project rail).
pub const ACTIVITY_VIEWS: [SurfaceId; 4] = [
    SurfaceId::Files,
    SurfaceId::Search,
    SurfaceId::Git,
    SurfaceId::Workflows,
];

/// The surfaces the bottom dock can show (region-strict Process dock).
pub const BOTTOM_VIEWS: [SurfaceId; 3] = [
    SurfaceId::Problems,
    SurfaceId::Terminal,
    SurfaceId::Decisions,
];

/// Clamp a ResizeRegion value into the region's bounds (§1.1). Finite
/// out-of-range values are clamped, never rejected (drag-end values
/// routinely land a fraction past a bound). The non-finite check is a
/// Rust-internal invariant guard: JSON cannot carry NaN/±Inf and serde_json
/// rejects out-of-range number literals at the parse boundary, so no wire
/// input can reach it — it exists for future non-wire callers, not as a wire
/// threat model.
pub fn clamp_region_size(region: RegionId, size_px: f32) -> Result<f32, ProtocolValidationError> {
    if !size_px.is_finite() {
        return Err(ProtocolValidationError::InvalidRegionSize);
    }
    let (min, max) = match region {
        RegionId::PrimarySidebar => (PRIMARY_SIDEBAR_MIN_PX, PRIMARY_SIDEBAR_MAX_PX),
        RegionId::AgentDock => (AGENT_DOCK_MIN_PX, AGENT_DOCK_MAX_PX),
        RegionId::BottomDock => (BOTTOM_DOCK_MIN_PX, BOTTOM_DOCK_MAX_PX),
    };
    Ok(size_px.clamp(min, max))
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SettingsPatchDto {
    #[serde(default)]
    pub reduced_motion: Option<bool>,
    #[serde(default)]
    pub theme: Option<String>,
    /// Editor preferences (P1 settings slice). Every field is optional and
    /// serde-defaulted, so a pre-P1 patch (`{"theme": "light"}`) still parses.
    #[serde(default)]
    pub editor_font_size: Option<u32>,
    #[serde(default)]
    pub editor_tab_size: Option<u32>,
    #[serde(default)]
    pub editor_word_wrap: Option<bool>,
    /// Rebindable keybinds (the same grammar as `Keybind::parse`). The
    /// desktop validates and canonicalizes each one before persisting.
    #[serde(default)]
    pub keybind_command_palette: Option<String>,
    #[serde(default)]
    pub keybind_fuzzy_find: Option<String>,
    #[serde(default)]
    pub keybind_toggle_chat: Option<String>,
    #[serde(default)]
    pub keybind_save: Option<String>,
    /// Startup update check (UI_SPEC §11). `None` leaves the stored value
    /// untouched; the About dialog's manual check ignores this flag.
    #[serde(default)]
    pub check_for_updates: Option<bool>,
    /// Settings > AI Gateway "Assistant providers": the ids the user turned
    /// off. `Some` replaces the whole list (an empty list re-enables every
    /// provider); `None` leaves it untouched. The desktop validates each id
    /// against `skarn_settings::KNOWN_PROVIDER_IDS`.
    #[serde(default)]
    pub disabled_providers: Option<Vec<String>>,
    /// Workspace trust for the agent's shell tool: risky commands need both
    /// trust and an approval. `None` leaves the stored value untouched.
    #[serde(default)]
    pub workspace_trusted: Option<bool>,
    /// Stage 3: global `local_only` privacy mode (blocks cloud decision providers).
    #[serde(default)]
    pub local_only: Option<bool>,
    /// Stage 3: per-workspace `local_only` override for the currently attached workspace.
    #[serde(default)]
    pub workspace_local_only: Option<bool>,
    /// Stage 3: clear the per-workspace `local_only` override so it inherits global.
    #[serde(default)]
    pub clear_workspace_local_only: Option<bool>,
    /// Stage 4: decision provider configuration patch.
    #[serde(default)]
    pub decision_providers: Option<DecisionProviderConfigPatchDto>,
    /// Optional per-plane CLI binary path overrides (`Some` replaces all 4 slots).
    #[serde(default)]
    pub plane_binaries: Option<PlaneBinaryOverridesDto>,
    /// Optional boot startup mode (`agents_standalone`, `editor_only`, `editor_split`, `both`, `restore_last`).
    #[serde(default)]
    pub startup_mode: Option<StartupMode>,
    /// Optional custom root folder for one-click Coding Plane CLI installs.
    /// `Some("")` clears back to Skarn's default `<app_data>/tools`.
    #[serde(default)]
    pub plane_install_root: Option<String>,
    /// Optional persisted last-selected ready execution plane id.
    /// `Some("")` clears back to `None` (`native_skarn`); `None` leaves untouched.
    #[serde(default)]
    pub last_execution_plane: Option<String>,
}

/// Boot startup surface preference for the desktop shell.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupMode {
    /// Boot directly into the Standalone Agents Window without spawning the Code Editor.
    AgentsStandalone,
    /// Boot into the Code Editor without the inline Agent dock.
    EditorOnly,
    /// Boot into the Code Editor (existing default).
    #[default]
    EditorSplit,
    /// Open both Agents and Editor peer windows together.
    Both,
    /// Reopen whichever surface (`editor` or `agents`) was last focused.
    RestoreLast,
}

pub fn default_last_active_surface() -> String {
    "editor".to_owned()
}

pub fn normalize_surface_name(raw: &str) -> String {
    if raw.trim().eq_ignore_ascii_case("agents") {
        "agents".to_owned()
    } else {
        "editor".to_owned()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    Connected,
    Connecting,
    Disconnected,
}
/// Mirrors `Keybind::parse`'s default grammar spelling for the rebindable
/// pair (the same values as skarn-settings' `default_command_palette` /
/// `default_toggle_chat`, settings.rs). String constants, not settings
/// types — the protocol crate stays settings-free.
fn default_keybind_command_palette() -> String {
    "Ctrl+Shift+P".into()
}
fn default_keybind_toggle_chat() -> String {
    "Ctrl+L".into()
}
fn default_keybind_fuzzy_find() -> String {
    "Ctrl+P".into()
}
fn default_keybind_save() -> String {
    "Ctrl+S".into()
}
fn default_editor_font_size() -> u32 {
    14
}
fn default_editor_tab_size() -> u32 {
    4
}
fn default_editor_word_wrap() -> bool {
    false
}
fn default_check_for_updates() -> bool {
    true
}

/// Card M1: per-provider enabled-model allowlist and custom model IDs.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProviderHarnessConfigDto {
    #[serde(default)]
    pub enabled_models: Vec<String>,
    #[serde(default)]
    pub custom_models: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SettingsViewDto {
    pub reduced_motion: bool,
    pub theme: String,
    /// §7.1's rebindable pair, populated from `settings.keybinds` (§5.1) so a
    /// user's egui-side rebind carries into the web shell.
    #[serde(default = "default_keybind_command_palette")]
    pub keybind_command_palette: String,
    #[serde(default = "default_keybind_toggle_chat")]
    pub keybind_toggle_chat: String,
    /// The other two settings keybinds (`fuzzy_find`, `save`), now resolved by
    /// the web shell's command keymap.
    #[serde(default = "default_keybind_fuzzy_find")]
    pub keybind_fuzzy_find: String,
    #[serde(default = "default_keybind_save")]
    pub keybind_save: String,
    /// Editor preferences applied to CodeMirror at runtime.
    #[serde(default = "default_editor_font_size")]
    pub editor_font_size: u32,
    #[serde(default = "default_editor_tab_size")]
    pub editor_tab_size: u32,
    #[serde(default = "default_editor_word_wrap")]
    pub editor_word_wrap: bool,
    /// Whether the shell checks for a newer release once per launch. The
    /// manual check in the About dialog is unaffected.
    #[serde(default = "default_check_for_updates")]
    pub check_for_updates: bool,
    /// Providers the user turned off in Settings > AI Gateway. Selection and
    /// visibility only: the desktop never disconnects, switches a live
    /// model, or makes a network call because a provider is listed here.
    #[serde(default)]
    pub disabled_providers: Vec<String>,
    /// Whether the user trusted this workspace to run risky agent shell
    /// commands. Read-only commands on the allowlist run regardless.
    #[serde(default)]
    pub workspace_trusted: bool,
    /// Stage 3: global `local_only` privacy mode.
    #[serde(default)]
    pub local_only: bool,
    /// Stage 3: per-workspace `local_only` override, if explicitly configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_local_only: Option<bool>,
    /// Stage 3: effective `local_only` (`workspace_local_only.unwrap_or(local_only)`).
    #[serde(default)]
    pub effective_local_only: bool,
    /// Stage 4: secret-free keyring presence flags for BYOK decision providers.
    #[serde(default)]
    pub jev_key_configured: bool,
    /// Boot startup mode (`editor_split` default for backward compatibility).
    #[serde(default)]
    pub startup_mode: StartupMode,
    #[serde(default)]
    pub gemini_key_configured: bool,
    #[serde(default)]
    pub custom_decision_key_configured: bool,
    /// Stage 4: secret-free decision provider status & configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_providers: Option<DecisionProviderStatusDto>,
    /// Card M1: per-provider harness model allowlists and custom model IDs.
    #[serde(default)]
    pub provider_models: BTreeMap<String, ProviderHarnessConfigDto>,
    /// Optional per-plane CLI binary path overrides.
    #[serde(default)]
    pub plane_binaries: PlaneBinaryOverridesDto,
    /// Optional custom root directory for one-click Coding Plane CLI installs
    /// (`None` = Skarn's platform data dir `<app_data>/tools`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane_install_root: Option<String>,
    /// Effective resolved default tools directory (`<app_data>/tools`) so the UI
    /// displays the real path when `plane_install_root` is unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_plane_install_root: Option<String>,
    /// Last-selected ready execution plane id persisted in `settings.json`
    /// (`None` = default to `native_skarn`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_execution_plane: Option<String>,
}
/// Phase Z2 serde defaults (§5.1 / §4.2): every field is defaulted so a
/// partial or pre-Z2 `LayoutDto` JSON deserializes — the values are §1.1's
/// table. These functions are also `sanitized()`'s fallbacks, so the wire
/// defaults and the sanitization floors cannot diverge.
fn default_primary_sidebar_width_px() -> f32 {
    PRIMARY_SIDEBAR_DEFAULT_PX
}
fn default_agent_dock_width_px() -> f32 {
    AGENT_DOCK_DEFAULT_PX
}
fn default_agent_dock_open() -> bool {
    false
}
fn default_bottom_dock_height_px() -> f32 {
    BOTTOM_DOCK_DEFAULT_PX
}
fn default_bottom_dock_open() -> bool {
    false
}
fn default_bottom_view() -> SurfaceId {
    SurfaceId::Terminal
}
fn default_editor_splits() -> u8 {
    EDITOR_SPLITS_MIN
}
fn default_activity_view() -> SurfaceId {
    SurfaceId::Files
}
fn default_primary_sidebar_open() -> bool {
    true
}

/// Deserialize persisted `bottom_view`, normalizing removed (`output`) or
/// legacy (`terminal_placeholder`) or out-of-region values safely on load.
pub fn deserialize_bottom_view<'de, D>(deserializer: D) -> Result<SurfaceId, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    Ok(match raw.as_str() {
        "problems" => SurfaceId::Problems,
        "terminal" | "terminal_placeholder" => SurfaceId::Terminal,
        "decisions" => SurfaceId::Decisions,
        _ => default_bottom_view(),
    })
}

/// Deserialize persisted `activity_view`, normalizing removed (`settings`) or
/// out-of-region (`problems`, `agent`, `output`, `terminal_placeholder`) values safely on load.
pub fn deserialize_activity_view<'de, D>(deserializer: D) -> Result<SurfaceId, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    Ok(match raw.as_str() {
        "files" => SurfaceId::Files,
        "search" => SurfaceId::Search,
        "git" => SurfaceId::Git,
        "workflows" => SurfaceId::Workflows,
        _ => default_activity_view(),
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutDto {
    #[serde(default = "default_primary_sidebar_width_px")]
    pub primary_sidebar_width_px: f32,
    #[serde(default = "default_agent_dock_width_px")]
    pub agent_dock_width_px: f32,
    #[serde(default = "default_agent_dock_open")]
    pub agent_dock_open: bool,
    #[serde(default = "default_bottom_dock_height_px")]
    pub bottom_dock_height_px: f32,
    #[serde(default = "default_bottom_dock_open")]
    pub bottom_dock_open: bool,
    #[serde(
        default = "default_bottom_view",
        deserialize_with = "deserialize_bottom_view"
    )]
    pub bottom_view: SurfaceId,
    #[serde(default = "default_editor_splits")]
    pub editor_splits: u8,
    /// The activity bar's active view (§5.1 — brief §6's "active activity
    /// view"). `bottom_view` above covers the bottom dock's active view.
    #[serde(
        default = "default_activity_view",
        deserialize_with = "deserialize_activity_view"
    )]
    pub activity_view: SurfaceId,
    /// Rust-owned sidebar open state (§5.1 — a collapsed sidebar must
    /// restore; `Ctrl+B` toggling needs it).
    #[serde(default = "default_primary_sidebar_open")]
    pub primary_sidebar_open: bool,
}

impl LayoutDto {
    /// §4.3 load-time sanitization: clamp all sizes into the §1.1 bounds
    /// (non-finite persisted values fall to the defaults), clamp
    /// `editor_splits` into `EDITOR_SPLITS_MIN..=EDITOR_SPLITS_MAX`, and
    /// reset `activity_view` / `bottom_view` if they name a surface outside
    /// the valid sets — a persisted value can never wedge the shell. Runs on
    /// settings load and after every accepted resize.
    pub fn sanitized(self) -> Self {
        Self {
            primary_sidebar_width_px: sanitize_region_size(
                RegionId::PrimarySidebar,
                self.primary_sidebar_width_px,
                default_primary_sidebar_width_px(),
            ),
            agent_dock_width_px: sanitize_region_size(
                RegionId::AgentDock,
                self.agent_dock_width_px,
                default_agent_dock_width_px(),
            ),
            bottom_dock_height_px: sanitize_region_size(
                RegionId::BottomDock,
                self.bottom_dock_height_px,
                default_bottom_dock_height_px(),
            ),
            agent_dock_open: self.agent_dock_open,
            bottom_dock_open: self.bottom_dock_open,
            bottom_view: if BOTTOM_VIEWS.contains(&self.bottom_view) {
                self.bottom_view
            } else {
                default_bottom_view()
            },
            editor_splits: self
                .editor_splits
                .clamp(EDITOR_SPLITS_MIN, EDITOR_SPLITS_MAX),
            activity_view: if ACTIVITY_VIEWS.contains(&self.activity_view) {
                self.activity_view
            } else {
                default_activity_view()
            },
            primary_sidebar_open: self.primary_sidebar_open,
        }
    }
}

/// Clamp a persisted size, falling to the default for non-finite values
/// (§4.3: "non-finite persisted values to the defaults" — an error, as
/// `clamp_region_size` treats it, would have nowhere to go here).
fn sanitize_region_size(region: RegionId, value: f32, fallback: f32) -> f32 {
    clamp_region_size(region, value).unwrap_or(fallback)
}

/// Field-for-field mirror of the §1.1 constants, delivered in
/// `bootstrap.layout_constraints` so no bound is ever a JS literal (§5.1).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutConstraintsDto {
    pub primary_sidebar_min_px: f32,
    pub primary_sidebar_max_px: f32,
    pub agent_dock_min_px: f32,
    pub agent_dock_max_px: f32,
    pub bottom_dock_min_px: f32,
    pub bottom_dock_max_px: f32,
    pub bottom_dock_max_workbench_ratio: f32,
    pub editor_min_width_px: f32,
    pub resize_hit_zone_min_px: f32,
}

impl LayoutConstraintsDto {
    /// The only constructor — field-for-field from the §1.1 constants, so the
    /// DTO and the constants cannot drift (§10's protocol test asserts
    /// exactly this).
    pub fn from_constants() -> Self {
        Self {
            primary_sidebar_min_px: PRIMARY_SIDEBAR_MIN_PX,
            primary_sidebar_max_px: PRIMARY_SIDEBAR_MAX_PX,
            agent_dock_min_px: AGENT_DOCK_MIN_PX,
            agent_dock_max_px: AGENT_DOCK_MAX_PX,
            bottom_dock_min_px: BOTTOM_DOCK_MIN_PX,
            bottom_dock_max_px: BOTTOM_DOCK_MAX_PX,
            bottom_dock_max_workbench_ratio: BOTTOM_DOCK_MAX_WORKBENCH_RATIO,
            editor_min_width_px: EDITOR_MIN_WIDTH_PX,
            resize_hit_zone_min_px: RESIZE_HIT_ZONE_MIN_PX,
        }
    }
}
