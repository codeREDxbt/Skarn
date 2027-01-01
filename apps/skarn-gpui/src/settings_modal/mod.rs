//! Native Studio v3 Tabbed Settings Workstation Modal (`Ctrl+,` / `Esc`).
//!
//! Backed directly by `SkarnRuntime` + `skarn-settings` + `skarn-settings::keyring`.
//! Strictly BYOK-only: zero preselection bias, zero "Recommended" badges, honest
//! Windows Credential Manager copy, and reactive mineral theme switching.

use std::collections::{BTreeMap, HashSet};

use gpui::{
    div, prelude::*, px, AsyncApp, Context, Entity, FontWeight, PathPromptOptions, Render,
    SharedString, Window,
};
use skarn_protocol::{
    PlaneAuthState, PlaneDescriptor, PlaneId, PlaneInstallState, PlaneKind, PlaneLoginFlowState,
    PlaneUpdateState,
};

use crate::composer::PERMISSION_MODE_OPTIONS;
use crate::runtime_bridge::{
    MergedPlaneView, RuntimeBridge, SettingsTab, StartupSurface, TranscriptViewMode,
};
use crate::theme::{
    concentric_radius, lh_ui, mono_label, mono_metric, tabular_nums, StudioTheme, ThemeVariant,
    CONTROL_H_SM, CONTROL_H_XS, FONT_MONO, RADIUS_2, RADIUS_PILL, RADIUS_SM, SIDEBAR_ACCENT_PX,
    SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5, SPACE_HALF, TYPE_BADGE, TYPE_BODY, TYPE_COMPACT,
    TYPE_HEADING, TYPE_META, TYPE_UI,
};
use crate::toasts::ToastTone;
use crate::ui::{
    brand_for_plane, brand_for_provider, icon, render_brand_icon, spinner_icon, studio_tooltip,
    ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioIcon, StudioKeycap, StudioModal,
    StudioTextInput, StudioToggleRow, BRAND_MD, ICON_MD, ICON_SM, ICON_XS,
};
use crate::updates::{current_version_highlights, UpdateStatus, CURRENT_VERSION, REPOSITORY_URL};

mod appearance;
mod cli_updates;
mod coding_planes;
mod labels;
mod login;
mod plane_details;
mod plane_header;
mod providers;
mod shell;
mod state;
mod updates;
mod workspace;

#[cfg(test)]
mod tests;

pub(crate) use labels::{
    SETTINGS_CLI_UPDATES_NOTE, SETTINGS_CODING_PLANES_NOTE, SETTINGS_PROVIDERS_KEY_NOTE,
    UPDATES_AUTO_CHECK_DESC, UPDATES_CHECKING_DETAIL, UPDATES_PAUSED_TITLE, UPDATES_SUBTITLE,
};

fn plane_settings_label(plane: &PlaneDescriptor) -> &str {
    match plane.kind {
        PlaneKind::AntigravityAcp => "Antigravity",
        PlaneKind::ClaudeAgentCli => "Claude Agent",
        PlaneKind::CodexAppServer => "Codex",
        PlaneKind::GeminiCliAcp => "Gemini CLI",
        _ => plane.display_name.as_str(),
    }
}

fn plane_auth_action_label(merged: &MergedPlaneView) -> &'static str {
    if merged.is_authenticated() {
        "Switch account"
    } else {
        "Sign in"
    }
}

fn plane_status_badge(
    merged: &MergedPlaneView,
    is_installing: bool,
    is_uninstalling: bool,
    login_flow: &PlaneLoginFlowState,
    t: StudioTheme,
) -> (&'static str, gpui::Rgba, gpui::Rgba) {
    if is_installing {
        ("Installing…", t.tint_accent, t.pyrite)
    } else if is_uninstalling {
        ("Uninstalling…", t.err_well, t.err)
    } else if matches!(login_flow, PlaneLoginFlowState::Starting { .. }) {
        ("Signing in…", t.tint_accent, t.pyrite)
    } else if matches!(login_flow, PlaneLoginFlowState::AwaitingCode { .. }) {
        ("Awaiting code", t.tint_accent, t.pyrite)
    } else if matches!(login_flow, PlaneLoginFlowState::Verifying { .. }) {
        ("Verifying…", t.tint_accent, t.pyrite)
    } else if matches!(login_flow, PlaneLoginFlowState::Failed { .. }) {
        ("Sign-in failed", t.err_well, t.err)
    } else if !merged.is_installed() {
        ("Not installed", t.surface_3, t.ink_muted)
    } else if merged.is_auth_required() {
        ("Sign-in required", t.warn_well, t.warn)
    } else if merged.update_state == PlaneUpdateState::Updating {
        ("Updating…", t.tint_accent, t.pyrite)
    } else if merged.update_state == PlaneUpdateState::UpdateAvailable {
        ("Update available", t.tint_accent, t.pyrite)
    } else if !merged.is_authenticated() && merged.descriptor.auth_state == PlaneAuthState::Unknown
    {
        ("Checking…", t.surface_3, t.ink_secondary)
    } else {
        ("Ready", t.ok_well, t.ok)
    }
}

fn plane_placeholder_path(kind: PlaneKind) -> &'static str {
    #[cfg(windows)]
    {
        match kind {
            PlaneKind::AntigravityAcp => r"%LOCALAPPDATA%\agy\bin\agy.exe",
            PlaneKind::ClaudeAgentCli => r"%USERPROFILE%\.local\bin\claude.exe",
            PlaneKind::CodexAppServer => r"%APPDATA%\npm\codex.cmd",
            PlaneKind::GeminiCliAcp => r"%APPDATA%\npm\gemini.cmd",
            _ => r"C:\path\to\cli.exe",
        }
    }
    #[cfg(not(windows))]
    {
        match kind {
            PlaneKind::AntigravityAcp => "~/.local/bin/agy",
            PlaneKind::ClaudeAgentCli => "~/.local/bin/claude",
            PlaneKind::CodexAppServer => "~/.local/bin/codex",
            PlaneKind::GeminiCliAcp => "~/.local/bin/gemini",
            _ => "/usr/local/bin/cli",
        }
    }
}

fn copy_text_with_toast(
    bridge: &Entity<RuntimeBridge>,
    text: String,
    toast_title: &'static str,
    cx: &mut Context<SettingsModalView>,
) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    bridge.update(cx, |b, cx| {
        b.push_toast(ToastTone::Ok, toast_title, None, None, cx);
    });
}

struct ProviderPreset {
    id: &'static str,
    label: &'static str,
    base_url: &'static str,
    needs_key: bool,
    detail: &'static str,
}

const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "anthropic",
        label: "Anthropic",
        base_url: "https://api.anthropic.com/v1",
        needs_key: true,
        detail: "Claude models via Anthropic API",
    },
    ProviderPreset {
        id: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        needs_key: true,
        detail: "GPT & o-series models",
    },
    ProviderPreset {
        id: "nvidia",
        label: "NVIDIA NIM",
        base_url: "https://integrate.api.nvidia.com/v1",
        needs_key: true,
        detail: "NVIDIA NIM inference catalog",
    },
    ProviderPreset {
        id: "gemini",
        label: "Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        needs_key: true,
        detail: "Google Gemini API",
    },
    ProviderPreset {
        id: "ollama",
        label: "Local / Ollama",
        base_url: "http://localhost:11434/v1",
        needs_key: false,
        detail: "Local offline inference on port 11434",
    },
    ProviderPreset {
        id: "custom",
        label: "Custom endpoint",
        base_url: "",
        needs_key: true,
        detail: "Any OpenAI-compatible endpoint",
    },
];

#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub(crate) struct SettingsBoundsCapture {
    pub(crate) modal_body: Option<gpui::Bounds<gpui::Pixels>>,
    pub(crate) tab_rail: Option<gpui::Bounds<gpui::Pixels>>,
    pub(crate) content_viewport: Option<gpui::Bounds<gpui::Pixels>>,
    pub(crate) cards: Vec<(String, gpui::Bounds<gpui::Pixels>)>,
    pub(crate) labels: Vec<(String, String)>,
}

#[cfg(test)]
fn record_probe_label(
    sink: &std::rc::Rc<std::cell::RefCell<SettingsBoundsCapture>>,
    key: String,
    label: impl Into<String>,
) {
    sink.borrow_mut().labels.push((key, label.into()));
}

#[cfg(test)]
fn probe_card(
    sink: std::rc::Rc<std::cell::RefCell<SettingsBoundsCapture>>,
    name: &'static str,
) -> gpui::AnyElement {
    gpui::canvas(
        move |b, _, _| {
            sink.borrow_mut().cards.push((name.to_string(), b));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

#[cfg(test)]
fn probe_slot(
    sink: std::rc::Rc<std::cell::RefCell<SettingsBoundsCapture>>,
    apply: impl FnOnce(&mut SettingsBoundsCapture, gpui::Bounds<gpui::Pixels>) + 'static,
) -> gpui::AnyElement {
    gpui::canvas(
        move |b, _, _| {
            apply(&mut sink.borrow_mut(), b);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

pub struct SettingsModalView {
    bridge: Entity<RuntimeBridge>,
    base_url_input: Entity<StudioTextInput>,
    api_key_input: Entity<StudioTextInput>,
    model_filter_input: Entity<StudioTextInput>,
    plane_path_inputs: BTreeMap<PlaneId, Entity<StudioTextInput>>,
    antigravity_login_code_input: Entity<StudioTextInput>,
    antigravity_login_code_empty: bool,
    antigravity_login_validation_err: Option<String>,
    was_settings_open: bool,
    last_antigravity_login_active: bool,
    expanded_planes: HashSet<PlaneId>,
    expanded_manual_planes: HashSet<PlaneId>,
    expanded_install_errors: HashSet<PlaneId>,
    confirm_uninstall_targets: BTreeMap<PlaneId, Result<String, String>>,
    pending_trust_prompt_mode: Option<skarn_protocol::AgentModeDto>,
    model_filter_query: String,
    selected_preset: Option<&'static str>,
    reveal_key: bool,
    highlights_expanded: bool,
    content_scroll: gpui::ScrollHandle,
    last_observer_key: u64,
    last_theme_variant: ThemeVariant,
    #[cfg(test)]
    bounds_capture: std::rc::Rc<std::cell::RefCell<SettingsBoundsCapture>>,
}
