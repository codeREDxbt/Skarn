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

pub(crate) const UPDATES_CHECKING_DETAIL: &str =
    "Checking GitHub Releases for a newer version of Skarn.";
pub(crate) const UPDATES_PAUSED_TITLE: &str = "Updates paused";
pub(crate) const UPDATES_SUBTITLE: &str =
    "Verify SHA-256 checksums before launching Windows installers from GitHub Releases.";
pub(crate) const UPDATES_AUTO_CHECK_DESC: &str =
    "Notify when a newer version is published on GitHub Releases. Skipped in Local-only mode.";
#[cfg(target_os = "windows")]
pub(crate) const SETTINGS_PROVIDERS_KEY_NOTE: &str =
    "Bring your own key. Keys stay in Windows Credential Manager.";
#[cfg(target_os = "linux")]
pub(crate) const SETTINGS_PROVIDERS_KEY_NOTE: &str =
    "Bring your own key. Keys stay in Linux Secret Service (OS keyring).";
#[cfg(target_os = "macos")]
pub(crate) const SETTINGS_PROVIDERS_KEY_NOTE: &str =
    "Bring your own key. Keys stay in macOS Keychain.";
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub(crate) const SETTINGS_PROVIDERS_KEY_NOTE: &str =
    "Bring your own key. Keys stay in your OS keyring.";
pub(crate) const SETTINGS_CODING_PLANES_NOTE: &str =
    "External coding agent CLIs run unmodified with their own credentials.";
pub(crate) const SETTINGS_CLI_UPDATES_NOTE: &str =
    "Check and update installed coding plane CLIs using their official installers.";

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

impl SettingsModalView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let (
            theme,
            current_url,
            overrides,
            initial_focused_plane,
            initial_settings_open,
            initial_agy_flow,
        ) = bridge.read_with(cx, |b, _| {
            (
                b.theme(),
                b.api_key_status().base_url,
                b.plane_binary_overrides(),
                b.settings_focused_plane.clone(),
                b.settings_open,
                b.merged_plane(&PlaneId::antigravity_acp())
                    .map(|m| m.login_flow)
                    .unwrap_or_default(),
            )
        });
        let bridge_url = bridge.clone();
        let base_url_input = cx.new(|cx| {
            StudioTextInput::new(
                "settings-base-url-input",
                "https://api.openai.com/v1",
                theme,
                cx,
            )
            .with_value(current_url)
            .with_monospace(true)
            .on_change(move |_, _, cx| {
                bridge_url.update(cx, |b, cx| b.clear_provider_feedback(cx));
            })
        });
        let bridge_key = bridge.clone();
        let api_key_input = cx.new(|cx| {
            StudioTextInput::new("settings-api-key-input", "Paste API key…", theme, cx)
                .with_masked(true)
                .with_monospace(true)
                .on_change(move |_, _, cx| {
                    bridge_key.update(cx, |b, cx| b.clear_provider_feedback(cx));
                })
        });
        let weak_self = cx.entity().downgrade();
        let model_filter_input = cx.new(|cx| {
            StudioTextInput::new("settings-model-filter-input", "Filter models…", theme, cx)
                .with_compact(true)
                .with_monospace(true)
                .on_change(move |val, _, cx| {
                    let _ = weak_self.update(cx, |this, cx| {
                        this.model_filter_query = val.to_string();
                        cx.notify();
                    });
                })
        });

        let mut plane_path_inputs = BTreeMap::new();
        for (pid, kind) in [
            (PlaneId::antigravity_acp(), PlaneKind::AntigravityAcp),
            (PlaneId::claude_agent_cli(), PlaneKind::ClaudeAgentCli),
            (PlaneId::codex_app_server(), PlaneKind::CodexAppServer),
            (PlaneId::gemini_cli_acp(), PlaneKind::GeminiCliAcp),
        ] {
            let initial_val = overrides.get_for_plane(&pid).unwrap_or("").to_string();
            let input_id = format!("settings-plane-path-{}", pid.as_str());
            let placeholder = plane_placeholder_path(kind);
            let input = cx.new(|cx| {
                StudioTextInput::new(input_id, placeholder, theme, cx)
                    .with_value(initial_val)
                    .with_compact(true)
                    .with_monospace(true)
            });
            plane_path_inputs.insert(pid, input);
        }

        let weak_for_code_change = cx.entity().downgrade();
        let weak_for_code_submit = cx.entity().downgrade();
        let antigravity_login_code_input = cx.new(|cx| {
            StudioTextInput::new(
                "settings-antigravity-login-code-input",
                "Paste code or redirect URL…",
                theme,
                cx,
            )
            .with_compact(true)
            .with_monospace(true)
            .on_change(move |val, _, cx| {
                let is_empty = val.trim().is_empty();
                let _ = weak_for_code_change.update(cx, |this, cx| {
                    this.antigravity_login_code_empty = is_empty;
                    if !is_empty {
                        this.antigravity_login_validation_err = None;
                    }
                    cx.notify();
                });
            })
            .on_submit(move |_, _, cx| {
                let _ = weak_for_code_submit.update(cx, |this, cx| {
                    this.submit_antigravity_login_code(cx);
                });
            })
        });

        let mut expanded_planes = HashSet::new();
        if let Some(pid) = initial_focused_plane {
            expanded_planes.insert(pid);
            bridge.update(cx, |b, _| {
                let _ = b.take_settings_focused_plane();
            });
        }
        let initial_agy_login_active = !matches!(initial_agy_flow, PlaneLoginFlowState::Idle);
        if initial_agy_login_active {
            expanded_planes.insert(PlaneId::antigravity_acp());
        }

        let initial_observer_key = bridge.read(cx).settings_observer_key();
        let initial_theme_variant = theme.variant;
        cx.observe(&bridge, |this, bridge, cx| {
            let (key, t, focused, settings_open, agy_flow) = bridge.read_with(cx, |b, _| {
                (
                    b.settings_observer_key(),
                    b.theme(),
                    b.settings_focused_plane.clone(),
                    b.settings_open,
                    b.merged_plane(&PlaneId::antigravity_acp())
                        .map(|m| m.login_flow)
                        .unwrap_or_default(),
                )
            });
            let closed_modal = this.was_settings_open && !settings_open;
            if closed_modal {
                this.clear_antigravity_login_input(cx);
            }
            this.was_settings_open = settings_open;

            let had_focus = if let Some(pid) = focused {
                this.expanded_planes.insert(pid);
                bridge.update(cx, |b, _| {
                    let _ = b.take_settings_focused_plane();
                });
                true
            } else {
                false
            };

            let agy_active = !matches!(agy_flow, PlaneLoginFlowState::Idle);
            let agy_transition = agy_active != this.last_antigravity_login_active;
            if agy_active && !this.last_antigravity_login_active {
                this.expanded_planes.insert(PlaneId::antigravity_acp());
            } else if !agy_active && this.last_antigravity_login_active {
                this.clear_antigravity_login_input(cx);
            }
            this.last_antigravity_login_active = agy_active;

            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.base_url_input
                    .update(cx, |inp, cx| inp.set_theme(t, cx));
                this.api_key_input
                    .update(cx, |inp, cx| inp.set_theme(t, cx));
                this.model_filter_input
                    .update(cx, |inp, cx| inp.set_theme(t, cx));
                this.antigravity_login_code_input
                    .update(cx, |inp, cx| inp.set_theme(t, cx));
                for inp in this.plane_path_inputs.values() {
                    inp.update(cx, |i, cx| i.set_theme(t, cx));
                }
            }
            if !had_focus && !closed_modal && !agy_transition && key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            base_url_input,
            api_key_input,
            model_filter_input,
            plane_path_inputs,
            antigravity_login_code_input,
            antigravity_login_code_empty: true,
            antigravity_login_validation_err: None,
            was_settings_open: initial_settings_open,
            last_antigravity_login_active: initial_agy_login_active,
            expanded_planes,
            expanded_manual_planes: HashSet::new(),
            expanded_install_errors: HashSet::new(),
            confirm_uninstall_targets: BTreeMap::new(),
            pending_trust_prompt_mode: None,
            model_filter_query: String::new(),
            selected_preset: None,
            reveal_key: false,
            highlights_expanded: false,
            content_scroll: gpui::ScrollHandle::new(),
            last_observer_key: initial_observer_key,
            last_theme_variant: initial_theme_variant,
            #[cfg(test)]
            bounds_capture: std::rc::Rc::new(std::cell::RefCell::new(
                SettingsBoundsCapture::default(),
            )),
        }
    }

    #[cfg(test)]
    pub(crate) fn is_plane_expanded(&self, plane_id: &PlaneId) -> bool {
        self.expanded_planes.contains(plane_id)
    }

    #[cfg(test)]
    pub(crate) fn content_scroll_handle(&self) -> gpui::ScrollHandle {
        self.content_scroll.clone()
    }

    #[cfg(test)]
    pub(crate) fn bounds_snapshot(&self) -> SettingsBoundsCapture {
        self.bounds_capture.borrow().clone()
    }

    pub fn sync_from_runtime(&mut self, cx: &mut Context<Self>) {
        let url = self.bridge.read(cx).api_key_status().base_url;
        if self.base_url_input.read(cx).value().is_empty() && !url.is_empty() {
            self.base_url_input
                .update(cx, |inp, cx| inp.set_value(url, cx));
        }
    }

    fn clear_antigravity_login_input(&mut self, cx: &mut Context<Self>) {
        if !self
            .antigravity_login_code_input
            .read(cx)
            .value()
            .is_empty()
        {
            self.antigravity_login_code_input
                .update(cx, |inp, cx| inp.set_value("", cx));
        }
        self.antigravity_login_code_empty = true;
        self.antigravity_login_validation_err = None;
    }

    fn submit_antigravity_login_code(&mut self, cx: &mut Context<Self>) {
        let flow = self.bridge.read_with(cx, |b, _| {
            b.merged_plane(&PlaneId::antigravity_acp())
                .map(|m| m.login_flow)
                .unwrap_or_default()
        });
        if !matches!(flow, PlaneLoginFlowState::AwaitingCode { .. }) {
            return;
        }
        let code = self
            .antigravity_login_code_input
            .read(cx)
            .value()
            .to_string();
        if code.trim().is_empty() {
            self.clear_antigravity_login_input(cx);
            self.antigravity_login_validation_err =
                Some("Paste the authorization code or redirect URL first.".to_owned());
            cx.notify();
            return;
        }
        // Clear the input buffer immediately after submit; never log or persist `code`.
        self.clear_antigravity_login_input(cx);
        let res = self.bridge.update(cx, |b, cx| {
            b.submit_plane_login_code_with_cx(PlaneId::antigravity_acp(), code, cx)
        });
        if let Err(err) = res {
            self.antigravity_login_validation_err = Some(err.message);
        }
        cx.notify();
    }

    fn cancel_antigravity_login(&mut self, cx: &mut Context<Self>) {
        self.clear_antigravity_login_input(cx);
        let _ = self.bridge.update(cx, |b, cx| {
            b.cancel_plane_login_with_cx(PlaneId::antigravity_acp(), cx)
        });
        cx.notify();
    }

    fn retry_antigravity_login(&mut self, cx: &mut Context<Self>) {
        self.clear_antigravity_login_input(cx);
        self.expanded_planes.insert(PlaneId::antigravity_acp());
        let _ = self.bridge.update(cx, |b, cx| {
            b.login_plane_cli_with_cx(PlaneId::antigravity_acp(), cx)
        });
        cx.notify();
    }

    fn render_antigravity_login_strip(
        &mut self,
        flow: &PlaneLoginFlowState,
        local_only: bool,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let inner_radius = concentric_radius(RADIUS_SM, SPACE_1);

        match flow {
            PlaneLoginFlowState::Idle => div().into_any_element(),
            PlaneLoginFlowState::Starting { .. } => div()
                .debug_selector(|| "settings-agy-login-strip".to_owned())
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id("settings-agy-login-starting")
                        .debug_selector(|| "settings-agy-login-starting".to_owned())
                        .w_full()
                        .min_w_0()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded(px(inner_radius))
                        .bg(t.well)
                        .border_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(160.0))
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(spinner_icon(
                                    "settings-agy-login-starting-spin",
                                    ICON_XS,
                                    t.pyrite,
                                    true,
                                    cx.reduce_motion(),
                                ))
                                .child(
                                    div()
                                        .text_size(px(TYPE_UI))
                                        .text_color(t.ink_secondary)
                                        .child("Starting Antigravity sign-in…"),
                                ),
                        )
                        .child(
                            StudioButton::new(
                                "settings-agy-login-cancel-btn",
                                "Cancel",
                                t,
                                ButtonVariant::Ghost,
                                None,
                                false,
                            )
                            .debug_selector(|| "settings-agy-login-cancel-btn".to_owned())
                            .h(px(CONTROL_H_XS))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_antigravity_login(cx);
                            })),
                        ),
                )
                .into_any_element(),
            PlaneLoginFlowState::AwaitingCode { auth_url, message } => {
                let url_for_open = auth_url.clone();
                let runtime_err = {
                    let lower = message.to_ascii_lowercase();
                    (lower.contains("first")
                        || lower.contains("empty")
                        || lower.contains("invalid"))
                    .then(|| message.clone())
                };
                let validation_err = self
                    .antigravity_login_validation_err
                    .clone()
                    .or(runtime_err);
                let connect_disabled = self.antigravity_login_code_empty || local_only;
                div()
                    .debug_selector(|| "settings-agy-login-strip".to_owned())
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .id("settings-agy-login-awaiting")
                            .debug_selector(|| "settings-agy-login-awaiting".to_owned())
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .rounded(px(inner_radius))
                            .bg(t.well)
                            .border_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(160.0))
                                            .text_size(px(TYPE_UI))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.ink_primary)
                                            .child("Paste authorization code or redirect URL"),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-open-btn",
                                            "Open login page",
                                            t,
                                            ButtonVariant::Ghost,
                                            Some(StudioIcon::PopOut),
                                            auth_url.trim().is_empty(),
                                        )
                                        .debug_selector(|| "settings-agy-login-open-btn".to_owned())
                                        .h(px(CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                let url = url_for_open.clone();
                                                cx.defer(move |cx| {
                                                    cx.open_url(&url);
                                                });
                                            }),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .debug_selector(|| {
                                                "settings-agy-login-input-wrap".to_owned()
                                            })
                                            .flex_1()
                                            .min_w(px(180.0))
                                            .overflow_hidden()
                                            .child(self.antigravity_login_code_input.clone()),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-connect-btn",
                                            "Connect",
                                            t,
                                            ButtonVariant::Accent,
                                            None,
                                            connect_disabled,
                                        )
                                        .debug_selector(|| {
                                            "settings-agy-login-connect-btn".to_owned()
                                        })
                                        .h(px(CONTROL_H_SM))
                                        .px(px(SPACE_3))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if this.antigravity_login_code_empty || local_only {
                                                    return;
                                                }
                                                this.submit_antigravity_login_code(cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-cancel-btn",
                                            "Cancel",
                                            t,
                                            ButtonVariant::Ghost,
                                            None,
                                            false,
                                        )
                                        .debug_selector(|| {
                                            "settings-agy-login-cancel-btn".to_owned()
                                        })
                                        .h(px(CONTROL_H_SM))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.cancel_antigravity_login(cx);
                                            }),
                                        ),
                                    ),
                            )
                            .when_some(validation_err, |col, err_msg| {
                                col.child(
                                    div()
                                        .debug_selector(|| {
                                            "settings-agy-login-validation-error".to_owned()
                                        })
                                        .w_full()
                                        .min_w_0()
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.err)
                                        .child(err_msg),
                                )
                            }),
                    )
                    .into_any_element()
            }
            PlaneLoginFlowState::Verifying { .. } => div()
                .debug_selector(|| "settings-agy-login-strip".to_owned())
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id("settings-agy-login-verifying")
                        .debug_selector(|| "settings-agy-login-verifying".to_owned())
                        .w_full()
                        .min_w_0()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded(px(inner_radius))
                        .bg(t.well)
                        .border_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(spinner_icon(
                                    "settings-agy-login-verifying-spin",
                                    ICON_XS,
                                    t.pyrite,
                                    true,
                                    cx.reduce_motion(),
                                ))
                                .child(
                                    div()
                                        .text_size(px(TYPE_UI))
                                        .text_color(t.ink_secondary)
                                        .child("Completing sign-in & loading models…"),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(180.0))
                                        .h(px(CONTROL_H_SM))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.surface)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .opacity(0.55)
                                        .flex()
                                        .items_center()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_UI))
                                        .text_color(t.ink_disabled)
                                        .child("Verifying code…"),
                                )
                                .child(
                                    StudioButton::new(
                                        "settings-agy-login-connect-btn",
                                        "Connect",
                                        t,
                                        ButtonVariant::Accent,
                                        None,
                                        true,
                                    )
                                    .h(px(CONTROL_H_SM))
                                    .px(px(SPACE_3))
                                    .text_size(px(TYPE_META)),
                                )
                                .child(
                                    StudioButton::new(
                                        "settings-agy-login-cancel-btn",
                                        "Cancel",
                                        t,
                                        ButtonVariant::Ghost,
                                        None,
                                        true,
                                    )
                                    .h(px(CONTROL_H_SM))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_META)),
                                ),
                        ),
                )
                .into_any_element(),
            PlaneLoginFlowState::Failed { message } => {
                let err_text = if message.trim().is_empty() {
                    "Antigravity sign-in failed.".to_owned()
                } else {
                    message.clone()
                };
                div()
                    .debug_selector(|| "settings-agy-login-strip".to_owned())
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .id("settings-agy-login-failed")
                            .debug_selector(|| "settings-agy-login-failed".to_owned())
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .rounded(px(inner_radius))
                            .bg(t.err_well)
                            .border_1()
                            .border_color(t.err.alpha(0.35))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(160.0))
                                    .text_size(px(TYPE_UI))
                                    .text_color(t.err)
                                    .child(err_text),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-retry-btn",
                                            "Try again",
                                            t,
                                            ButtonVariant::Hairline,
                                            None,
                                            local_only,
                                        )
                                        .debug_selector(|| {
                                            "settings-agy-login-retry-btn".to_owned()
                                        })
                                        .h(px(CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if local_only {
                                                    return;
                                                }
                                                this.retry_antigravity_login(cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-dismiss-btn",
                                            "Dismiss",
                                            t,
                                            ButtonVariant::Ghost,
                                            None,
                                            false,
                                        )
                                        .debug_selector(|| {
                                            "settings-agy-login-dismiss-btn".to_owned()
                                        })
                                        .h(px(CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.cancel_antigravity_login(cx);
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
        }
    }

    fn apply_preset(&mut self, preset: &'static ProviderPreset, cx: &mut Context<Self>) {
        self.selected_preset = Some(preset.id);
        self.bridge
            .update(cx, |b, cx| b.clear_provider_feedback(cx));
        if !preset.base_url.is_empty() {
            let url = preset.base_url.to_string();
            self.base_url_input
                .update(cx, |inp, cx| inp.set_value(url, cx));
        }
        cx.notify();
    }

    fn connect_clicked(&mut self, cx: &mut Context<Self>) {
        let base_url = self.base_url_input.read(cx).value().to_string();
        let raw_key = self.api_key_input.read(cx).value().to_string();
        let has_stored_key = self.bridge.read(cx).api_key_status().has_key;
        let is_ollama = base_url.to_ascii_lowercase().contains("11434")
            || base_url.to_ascii_lowercase().contains("ollama");
        let effective_key = if raw_key.trim().is_empty() && is_ollama {
            "ollama".to_string()
        } else {
            raw_key
        };
        let use_stored = effective_key.trim().is_empty() && has_stored_key;

        self.bridge.update(cx, |b, cx| {
            b.connect_provider(effective_key, base_url, use_stored, cx);
        });
        if !self.api_key_input.read(cx).value().is_empty() {
            self.api_key_input
                .update(cx, |inp, cx| inp.set_value("", cx));
        }
    }

    fn render_tab_btn(
        &self,
        tab: SettingsTab,
        active: SettingsTab,
        label: &'static str,
        ic: StudioIcon,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = tab == active;
        div()
            .id(SharedString::from(format!("settings-tab-{label}")))
            .relative()
            .h(px(30.0))
            .px(px(SPACE_3))
            .rounded_r(px(RADIUS_SM))
            .bg(if selected {
                t.elevated
            } else {
                t.surface.alpha(0.0)
            })
            .hover(|s| s.bg(t.surface_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .text_size(px(TYPE_UI))
            .font_weight(if selected {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(if selected {
                t.ink_bright
            } else {
                t.ink_secondary
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bridge.update(cx, |b, cx| b.set_settings_tab(tab, cx));
            }))
            .when(selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(SIDEBAR_ACCENT_PX))
                        .bg(t.pyrite),
                )
            })
            .child(icon(
                ic,
                ICON_MD,
                if selected { t.pyrite } else { t.ink_muted },
            ))
            .child(label)
    }

    fn render_coding_planes_section(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_dark = !t.variant.is_light();
        let (
            planes,
            overrides,
            is_redetecting,
            streaming_set,
            local_only,
            custom_install_root,
            effective_install_root,
        ) = self.bridge.read_with(cx, |b, _| {
            let coding: Vec<MergedPlaneView> = b
                .merged_planes()
                .into_iter()
                .filter(|p| !p.descriptor.id.is_native_skarn())
                .collect();
            let streaming_set: HashSet<PlaneId> = coding
                .iter()
                .filter(|p| b.is_plane_streaming(&p.descriptor.id))
                .map(|p| p.descriptor.id.clone())
                .collect();
            (
                coding,
                b.plane_binary_overrides(),
                b.is_plane_redetecting(),
                streaming_set,
                b.local_only,
                b.plane_install_root().map(str::to_owned),
                b.effective_plane_install_root(),
            )
        });

        let has_custom_root = custom_install_root.is_some();
        let install_root_display = effective_install_root
            .clone()
            .unwrap_or_else(|| "Skarn default tools folder".to_owned());
        let install_location_bar = div()
            .id("settings-planes-install-location-bar")
            .debug_selector(|| "settings-planes-install-location-bar".to_string())
            .relative()
            .w_full()
            .min_w_0()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(t.well)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .child(
                div()
                    .flex_1()
                    .min_w(px(160.0))
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("INSTALL LOCATION"),
                    )
                    .child(
                        mono_label(TYPE_BADGE, t.ink_primary)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child({
                                let sep = std::path::MAIN_SEPARATOR;
                                let trimmed = install_root_display
                                    .trim_end_matches(['\\', '/']);
                                if has_custom_root {
                                    format!("{trimmed}{sep}<plane>{sep}")
                                } else {
                                    format!("{install_root_display} (default)")
                                }
                            }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        StudioButton::new(
                            "settings-planes-choose-folder-btn",
                            "Choose Folder…",
                            t,
                            ButtonVariant::Hairline,
                            Some(StudioIcon::Folder),
                            false,
                        )
                        .h(px(CONTROL_H_XS))
                        .px(px(SPACE_2))
                        .text_size(px(TYPE_META))
                        .tooltip(studio_tooltip(
                            t,
                            "Choose the parent folder; each CLI installs into a <plane> subfolder inside it",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                b.prompt_select_plane_install_root(cx);
                            });
                        })),
                    )
                    .child(
                        StudioButton::new(
                            "settings-planes-reset-folder-btn",
                            "Reset",
                            t,
                            ButtonVariant::Ghost,
                            None,
                            !has_custom_root,
                        )
                        .h(px(CONTROL_H_XS))
                        .px(px(SPACE_2))
                        .text_size(px(TYPE_META))
                        .tooltip(studio_tooltip(t, "Reset to Skarn's default tools folder"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.bridge.update(cx, |b, cx| {
                                b.save_plane_install_root(None, cx)
                            });
                        })),
                    ),
            );
        #[cfg(test)]
        let install_location_bar = install_location_bar.child(probe_card(
            self.bounds_capture.clone(),
            "providers.install_location_bar",
        ));

        let redetect_icon = if is_redetecting {
            spinner_icon(
                "settings-planes-redetect-spinner",
                ICON_SM,
                t.ink_disabled,
                true,
                cx.reduce_motion(),
            )
        } else {
            icon(StudioIcon::Refresh, ICON_SM, t.ink_primary).into_any_element()
        };

        let header = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap(px(SPACE_2))
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.0))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_HALF))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_HEADING))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child("Coding Planes"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .child(SETTINGS_CODING_PLANES_NOTE),
                    ),
            )
            .child(
                StudioButton::new_with_icon_element(
                    "settings-planes-redetect-btn",
                    if is_redetecting {
                        "Detecting…"
                    } else {
                        "Re-detect"
                    },
                    t,
                    ButtonVariant::Hairline,
                    redetect_icon,
                    is_redetecting,
                )
                .h(px(CONTROL_H_SM))
                .tooltip(studio_tooltip(
                    t,
                    "Re-scan PATH, user-local directories, and configured binary paths",
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this
                        .bridge
                        .update(cx, |b, cx| b.redetect_planes_with_cx(cx));
                })),
            );

        let rows = planes.into_iter().map(|merged| {
            let plane = &merged.descriptor;
            let pid = plane.id.clone();
            let pid_toggle = pid.clone();
            let pid_manual_toggle = pid.clone();
            let pid_err_toggle = pid.clone();
            let pid_save = pid.clone();
            let pid_clear = pid.clone();
            let pid_update = pid.clone();
            let pid_install = pid.clone();
            let pid_login = pid.clone();
            let pid_browse = pid.clone();
            let plane_kind = plane.kind;
            let label = plane_settings_label(plane).to_string();
            let is_installed = merged.is_installed();
            let is_auth_req = merged.is_auth_required();
            let is_authenticated = merged.is_authenticated();
            let live_model_count = plane.models.len();
            let is_streaming = streaming_set.contains(&pid);
            let is_login_pending = merged.login_pending;
            let install_state = merged.install_state.clone();
            let is_installing = matches!(
                install_state,
                Some(PlaneInstallState::Installing { .. })
            );
            let is_uninstalling = matches!(
                install_state,
                Some(PlaneInstallState::Uninstalling { .. })
            );
            let install_failed = match install_state {
                Some(PlaneInstallState::Failed {
                    ref error,
                    ref output_snippet,
                }) => Some((error.clone(), output_snippet.clone())),
                _ => None,
            };
            let is_updating = merged.update_state == PlaneUpdateState::Updating;
            let is_models_refreshing = merged.models_refreshing;
            let refresh_status_line = merged.refresh_status.clone();
            let account_label = plane.account_label.clone();
            let is_antigravity = plane_kind == PlaneKind::AntigravityAcp;
            let login_flow = if is_antigravity {
                merged.login_flow.clone()
            } else {
                PlaneLoginFlowState::Idle
            };
            let is_agy_login_active =
                is_antigravity && !matches!(login_flow, PlaneLoginFlowState::Idle);
            let uninstall_confirm = self.confirm_uninstall_targets.get(&pid).cloned();
            let has_update = merged.update_state == PlaneUpdateState::UpdateAvailable;
            let can_self_update = merged.can_self_update;
            let latest_version = merged.latest_version.clone();
            let manual_update_cmd = (merged.update_state == PlaneUpdateState::ManualRequired)
                .then(|| merged.manual_command.clone())
                .flatten();
            let version_label = merged.installed_version.as_ref().map(|v| format!("v{v}"));
            let override_val = overrides.get_for_plane(&pid).map(str::to_owned);
            let has_override = override_val.as_deref().is_some_and(|s| !s.is_empty());
            let expanded = self.expanded_planes.contains(&pid);
            let manual_expanded = self.expanded_manual_planes.contains(&pid);
            let err_output_expanded = self.expanded_install_errors.contains(&pid);
            let setup_cmds = skarn_runtime::plane_setup_commands(plane_kind);
            let auth_action_label = plane_auth_action_label(&merged);

            let (badge_label, badge_bg, badge_fg) =
                plane_status_badge(&merged, is_installing, is_uninstalling, &login_flow, t);
            #[cfg(test)]
            record_probe_label(
                &self.bounds_capture,
                format!("settings-plane-badge-{}", pid.as_str()),
                badge_label,
            );

            let path_line = if let Some(ref resolved) = plane.resolved_path {
                Some((resolved.clone(), t.ink_muted))
            } else if has_override {
                Some(("Configured override path not found".to_string(), t.warn))
            } else {
                None
            };

            let show_setup_cmds = (!is_installed || is_auth_req) && setup_cmds.is_some() && manual_expanded;
            let path_input = self.plane_path_inputs.get(&pid).cloned();
            let path_input_for_save = path_input.clone();
            let path_input_for_clear = path_input.clone();
            let path_input_for_browse = path_input.clone();
            let custom_target_for_install = custom_install_root.clone();

            let card = div()
                .id(SharedString::from(format!("settings-plane-card-{}", pid.as_str())))
                .debug_selector({
                    let s = pid.as_str().to_string();
                    move || format!("settings-plane-card-{s}")
                })
                .relative()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .overflow_hidden()
                .p(px(SPACE_3))
                .rounded(px(RADIUS_SM))
                .bg(t.elevated)
                .border_1()
                .border_color(if expanded { t.pyrite.alpha(0.65) } else { t.grid_minor })
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(render_brand_icon(
                                    brand_for_plane(plane_kind),
                                    BRAND_MD,
                                    is_dark,
                                ))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(TYPE_UI))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ink_bright)
                                        .child(label.clone()),
                                )
                                .when_some(version_label, |row, ver| {
                                    row.child(
                                        mono_metric(TYPE_BADGE, t.ink_muted)
                                            .flex_shrink_0()
                                            .child(ver),
                                    )
                                })
                                .child(
                                    div()
                                        .debug_selector({
                                            let s = pid.as_str().to_owned();
                                            move || format!("settings-plane-badge-{s}")
                                        })
                                        .flex_shrink_0()
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_HALF))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(badge_bg)
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(badge_fg)
                                        .child(badge_label),
                                )
                                .when_some(account_label.clone().filter(|_| is_installed && !is_auth_req), |row, acct| {
                                    #[cfg(test)]
                                    record_probe_label(
                                        &self.bounds_capture,
                                        format!("settings-plane-account-{}", pid.as_str()),
                                        acct.clone(),
                                    );
                                    row.child(
                                        div()
                                            .debug_selector({
                                                let s = pid.as_str().to_owned();
                                                move || format!("settings-plane-account-{s}")
                                            })
                                            .max_w(px(260.0))
                                            .min_w_0()
                                            .truncate()
                                            .px(px(SPACE_2))
                                            .py(px(SPACE_HALF))
                                            .rounded(px(RADIUS_PILL))
                                            .bg(t.surface)
                                            .border_1()
                                            .border_color(t.grid_minor)
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_secondary)
                                            .child(acct),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_1))
                                .when(!is_installed && !is_installing, |acts| {
                                    let target_dir = custom_target_for_install.clone();
                                    #[cfg(test)]
                                    record_probe_label(
                                        &self.bounds_capture,
                                        format!("settings-plane-install-{}", pid.as_str()),
                                        "Install",
                                    );
                                    acts.child(
                                        StudioButton::new(
                                            SharedString::from(format!(
                                                "settings-plane-install-{}",
                                                pid.as_str()
                                            )),
                                            "Install",
                                            t,
                                            ButtonVariant::Accent,
                                            Some(StudioIcon::Download),
                                            local_only,
                                        )
                                        .debug_selector({
                                            let s = pid.as_str().to_owned();
                                            move || format!("settings-plane-install-{s}")
                                        })
                                        .h(px(CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .tooltip(studio_tooltip(
                                            t,
                                            if local_only {
                                                "Disabled in Local-only privacy mode"
                                            } else {
                                                "Download and install into the selected folder"
                                            },
                                        ))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let target = pid_install.clone();
                                            let dir = target_dir.clone();
                                            let _ = this.bridge.update(cx, |b, cx| {
                                                b.install_plane_cli_with_cx(target, dir, cx)
                                            });
                                        })),
                                    )
                                    .when(setup_cmds.is_some(), |a| {
                                        a.child(
                                            StudioButton::new(
                                                SharedString::from(format!(
                                                    "settings-plane-manual-{}",
                                                    pid.as_str()
                                                )),
                                                if manual_expanded { "Hide cmd" } else { "Manual" },
                                                t,
                                                ButtonVariant::Ghost,
                                                None,
                                                false,
                                            )
                                            .h(px(CONTROL_H_XS))
                                            .px(px(SPACE_2))
                                            .text_size(px(TYPE_META))
                                            .tooltip(studio_tooltip(
                                                t,
                                                "Show or copy the manual terminal install command",
                                            ))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !this
                                                    .expanded_manual_planes
                                                    .remove(&pid_manual_toggle)
                                                {
                                                    this.expanded_manual_planes
                                                        .insert(pid_manual_toggle.clone());
                                                }
                                                cx.notify();
                                            })),
                                        )
                                    })
                                })
                                .when(is_installing, |acts| {
                                    acts.child(
                                        div()
                                            .h(px(CONTROL_H_XS))
                                            .px(px(SPACE_2))
                                            .rounded(px(RADIUS_SM))
                                            .bg(t.surface)
                                            .border_1()
                                            .border_color(t.grid_minor)
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.pyrite)
                                            .child(spinner_icon(
                                                SharedString::from(format!(
                                                    "settings-plane-install-spin-{}",
                                                    pid.as_str()
                                                )),
                                                ICON_XS,
                                                t.pyrite,
                                                true,
                                                cx.reduce_motion(),
                                            ))
                                            .child("Installing…"),
                                    )
                                })
                                .when(is_uninstalling, |acts| {
                                    acts.child(
                                        div()
                                            .h(px(CONTROL_H_XS))
                                            .px(px(SPACE_2))
                                            .rounded(px(RADIUS_SM))
                                            .bg(t.err_well)
                                            .border_1()
                                            .border_color(t.err.alpha(0.35))
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.err)
                                            .child(spinner_icon(
                                                SharedString::from(format!(
                                                    "settings-plane-uninstall-spin-{}",
                                                    pid.as_str()
                                                )),
                                                ICON_XS,
                                                t.err,
                                                true,
                                                cx.reduce_motion(),
                                            ))
                                            .child("Uninstalling…"),
                                    )
                                })
                                .when(
                                    is_installed
                                        && !is_updating
                                        && !is_installing
                                        && !is_uninstalling
                                        && !is_agy_login_active,
                                    |acts| {
                                        let collapsed_login_label = auth_action_label;
                                        #[cfg(test)]
                                        record_probe_label(
                                            &self.bounds_capture,
                                            format!("settings-plane-login-{}", pid.as_str()),
                                            collapsed_login_label,
                                        );
                                        let collapsed_login_tooltip = if local_only {
                                            "Disabled in Local-only privacy mode"
                                        } else if is_login_pending {
                                            "Sign-in already open in Terminal"
                                        } else if is_antigravity && is_authenticated {
                                            "Switch account inside Skarn's isolated Antigravity profile"
                                        } else if is_antigravity {
                                            "Sign in with Google directly in Skarn"
                                        } else if is_authenticated {
                                            "Switch account in Terminal"
                                        } else {
                                            "Open native browser sign-in flow in Terminal"
                                        };
                                        acts.child(
                                            StudioButton::new(
                                                SharedString::from(format!(
                                                    "settings-plane-login-{}",
                                                    pid.as_str()
                                                )),
                                                collapsed_login_label,
                                                t,
                                                if is_auth_req {
                                                    ButtonVariant::Accent
                                                } else {
                                                    ButtonVariant::Hairline
                                                },
                                                Some(if is_antigravity {
                                                    StudioIcon::Globe
                                                } else {
                                                    StudioIcon::Terminal
                                                }),
                                                local_only || is_login_pending,
                                            )
                                            .debug_selector({
                                                let s = pid.as_str().to_owned();
                                                move || format!("settings-plane-login-{s}")
                                            })
                                            .h(px(CONTROL_H_XS))
                                            .px(px(SPACE_2))
                                            .text_size(px(TYPE_META))
                                            .tooltip(studio_tooltip(t, collapsed_login_tooltip))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if local_only || is_login_pending {
                                                    return;
                                                }
                                                let target = pid_login.clone();
                                                let bridge = this.bridge.clone();
                                                cx.defer(move |cx| {
                                                    let _ = bridge.update(cx, |b, cx| {
                                                        b.login_plane_cli_with_cx(target, cx)
                                                    });
                                                });
                                            })),
                                        )
                                        .when(is_login_pending, |a| {
                                            a.child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "settings-plane-check-login-{}",
                                                        pid.as_str()
                                                    )),
                                                    "Check login",
                                                    t,
                                                    ButtonVariant::Hairline,
                                                    Some(StudioIcon::Refresh),
                                                    is_redetecting,
                                                )
                                                .h(px(CONTROL_H_XS))
                                                .px(px(SPACE_2))
                                                .text_size(px(TYPE_META))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    let bridge = this.bridge.clone();
                                                    cx.defer(move |cx| {
                                                        let _ = bridge.update(cx, |b, cx| {
                                                            b.redetect_planes_with_cx(cx)
                                                        });
                                                    });
                                                })),
                                            )
                                        })
                                    },
                                )
                                .when(has_update && can_self_update && !is_updating, |acts| {
                                    let latest_lbl = latest_version
                                        .as_deref()
                                        .map(|v| format!("Update to v{v}"))
                                        .unwrap_or_else(|| "Update".to_string());
                                    let upd_disabled = is_streaming || local_only;
                                    acts.child(
                                        StudioButton::new(
                                            SharedString::from(format!(
                                                "settings-plane-update-{}",
                                                pid.as_str()
                                            )),
                                            latest_lbl,
                                            t,
                                            ButtonVariant::Accent,
                                            Some(StudioIcon::Refresh),
                                            upd_disabled,
                                        )
                                        .h(px(CONTROL_H_XS))
                                        .text_size(px(TYPE_META))
                                        .tooltip(studio_tooltip(
                                            t,
                                            if local_only {
                                                "Disabled in Local-only privacy mode"
                                            } else if is_streaming {
                                                "Wait for active turn to finish"
                                            } else {
                                                "Update in place inside the plane's install directory"
                                            },
                                        ))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let target = pid_update.clone();
                                            let _ = this.bridge.update(cx, |b, cx| {
                                                b.update_plane_cli_with_cx(target, cx)
                                            });
                                        })),
                                    )
                                })
                                .when(is_updating, |acts| {
                                    acts.child(
                                        div()
                                            .h(px(CONTROL_H_XS))
                                            .px(px(SPACE_2))
                                            .rounded(px(RADIUS_SM))
                                            .bg(t.surface)
                                            .border_1()
                                            .border_color(t.grid_minor)
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.pyrite)
                                            .child(spinner_icon(
                                                SharedString::from(format!(
                                                    "settings-plane-spin-{}",
                                                    pid.as_str()
                                                )),
                                                ICON_XS,
                                                t.pyrite,
                                                true,
                                                cx.reduce_motion(),
                                            ))
                                            .child("Updating…"),
                                    )
                                })
                                .child({
                                    let toggle_label = if expanded { "Hide" } else { "Configure" };
                                    #[cfg(test)]
                                    record_probe_label(
                                        &self.bounds_capture,
                                        format!("settings-plane-toggle-{}", pid.as_str()),
                                        toggle_label,
                                    );
                                    StudioButton::new(
                                        SharedString::from(format!(
                                            "settings-plane-toggle-{}",
                                            pid.as_str()
                                        )),
                                        toggle_label,
                                        t,
                                        ButtonVariant::Ghost,
                                        Some(if expanded {
                                            StudioIcon::ChevronUp
                                        } else {
                                            StudioIcon::ChevronDown
                                        }),
                                        false,
                                    )
                                    .debug_selector({
                                        let s = pid.as_str().to_owned();
                                        move || format!("settings-plane-toggle-{s}")
                                    })
                                    .h(px(CONTROL_H_XS))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_META))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.expanded_planes.remove(&pid_toggle) {
                                            this.expanded_planes.insert(pid_toggle.clone());
                                        }
                                        cx.notify();
                                    }))
                                }),
                        ),
                )
                .when_some(path_line, |col, (path_str, color)| {
                    col.child(
                        mono_label(TYPE_BADGE, color)
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .child(path_str),
                    )
                })
                .when(is_agy_login_active, |col| {
                    col.child(self.render_antigravity_login_strip(&login_flow, local_only, t, cx))
                })
                .when_some(install_failed, |col, (err_msg, snippet)| {
                    let has_snippet = snippet.is_some();
                    col.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .rounded(px(concentric_radius(RADIUS_SM, SPACE_1)))
                            .bg(t.err_well)
                            .border_1()
                            .border_color(t.err.alpha(0.35))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(140.0))
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.err)
                                            .child(err_msg),
                                    )
                                    .when(has_snippet, |row| {
                                        row.child(
                                            StudioButton::new(
                                                SharedString::from(format!(
                                                    "settings-plane-err-toggle-{}",
                                                    pid.as_str()
                                                )),
                                                if err_output_expanded {
                                                    "Hide output"
                                                } else {
                                                    "Show output"
                                                },
                                                t,
                                                ButtonVariant::Ghost,
                                                None,
                                                false,
                                            )
                                            .h(px(CONTROL_H_XS))
                                            .px(px(SPACE_1))
                                            .text_size(px(TYPE_BADGE))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !this
                                                    .expanded_install_errors
                                                    .remove(&pid_err_toggle)
                                                {
                                                    this.expanded_install_errors
                                                        .insert(pid_err_toggle.clone());
                                                }
                                                cx.notify();
                                            })),
                                        )
                                    }),
                            )
                            .when_some(
                                snippet.filter(|_| err_output_expanded),
                                |box_el, text| {
                                    box_el.child(
                                        mono_label(TYPE_BADGE, t.ink_secondary)
                                            .w_full()
                                            .min_w_0()
                                            .p(px(SPACE_2))
                                            .rounded(px(RADIUS_2))
                                            .bg(t.well)
                                            .child(text),
                                    )
                                },
                            ),
                    )
                })
                .when(show_setup_cmds, |col| {
                    let Some(cmds) = setup_cmds else {
                        return col;
                    };
                    let cmd_rows: Vec<(&'static str, &'static str, &'static str)> = if !is_installed {
                        vec![
                            ("INSTALL", cmds.install_cmd, "Install command copied"),
                            ("SIGN IN", cmds.login_cmd, "Sign-in command copied"),
                        ]
                    } else {
                        vec![("SIGN IN", cmds.login_cmd, "Sign-in command copied")]
                    };
                    col.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pt(px(SPACE_2))
                            .border_t_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_2))
                            .children(cmd_rows.into_iter().enumerate().map(|(c_idx, (tag, cmd, toast))| {
                                let cmd_copy = cmd.to_string();
                                let cmd_term = cmd.to_string();
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .text_size(px(TYPE_BADGE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_muted)
                                            .child(tag),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .child(
                                                mono_label(TYPE_BADGE, t.ink_primary)
                                                    .flex_1()
                                                    .min_w(px(140.0))
                                                    .overflow_hidden()
                                                    .truncate()
                                                    .px(px(SPACE_2))
                                                    .py(px(SPACE_1))
                                                    .rounded(px(concentric_radius(RADIUS_SM, SPACE_1)))
                                                    .bg(t.well)
                                                    .border_1()
                                                    .border_color(t.grid_minor)
                                                    .child(cmd),
                                            )
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "settings-plane-copy-{}-{c_idx}",
                                                        pid.as_str()
                                                    )),
                                                    "Copy",
                                                    t,
                                                    ButtonVariant::Hairline,
                                                    Some(StudioIcon::Copy),
                                                    false,
                                                )
                                                .h(px(CONTROL_H_XS))
                                                .px(px(SPACE_2))
                                                .text_size(px(TYPE_META))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    copy_text_with_toast(
                                                        &this.bridge,
                                                        cmd_copy.clone(),
                                                        toast,
                                                        cx,
                                                    );
                                                })),
                                            )
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "settings-plane-term-{}-{c_idx}",
                                                        pid.as_str()
                                                    )),
                                                    "Open in Terminal",
                                                    t,
                                                    ButtonVariant::Hairline,
                                                    Some(StudioIcon::Terminal),
                                                    false,
                                                )
                                                .h(px(CONTROL_H_XS))
                                                .px(px(SPACE_2))
                                                .text_size(px(TYPE_META))
                                                .tooltip(studio_tooltip(
                                                    t,
                                                    "Stage command in terminal without running it automatically",
                                                ))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.open_terminal_ready_with_command(
                                                            &cmd_term, cx,
                                                        );
                                                    });
                                                })),
                                            ),
                                    )
                            })),
                    )
                })
                .when_some(
                    manual_update_cmd,
                    |col, cmd| {
                        let cmd_copy = cmd.clone();
                        col.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .pt(px(SPACE_2))
                                .border_t_1()
                                .border_color(t.grid_minor)
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(
                                    mono_label(TYPE_BADGE, t.ink_secondary)
                                        .flex_1()
                                        .min_w(px(140.0))
                                        .truncate()
                                        .child(cmd),
                                )
                                .child(
                                    StudioButton::new(
                                        SharedString::from(format!(
                                            "settings-plane-manual-copy-{}",
                                            pid.as_str()
                                        )),
                                        "Copy",
                                        t,
                                        ButtonVariant::Hairline,
                                        Some(StudioIcon::Copy),
                                        false,
                                    )
                                    .h(px(CONTROL_H_XS))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_META))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        copy_text_with_toast(
                                            &this.bridge,
                                            cmd_copy.clone(),
                                            "Update command copied",
                                            cx,
                                        );
                                    })),
                                ),
                        )
                    },
                )
                .when(expanded, |col| {
                    let pid_reauth = pid.clone();
                    let pid_refresh_models = pid.clone();
                    let pid_uninstall_open = pid.clone();
                    let pid_uninstall_confirm = pid.clone();
                    let pid_uninstall_cancel = pid.clone();
                    let reauth_label = auth_action_label;
                    let refresh_status_color = refresh_status_line.as_deref().map(|msg| {
                        let lower = msg.to_ascii_lowercase();
                        if is_models_refreshing {
                            t.pyrite
                        } else if lower.contains("timed out")
                            || lower.contains("failed")
                            || lower.contains("error")
                            || lower.contains("no models")
                        {
                            t.err
                        } else if lower.contains("sign-in") {
                            t.warn
                        } else if lower.starts_with("loaded") {
                            t.ok
                        } else {
                            t.ink_secondary
                        }
                    });
                    col.when(is_installed, |c| {
                        #[cfg(test)]
                        record_probe_label(
                            &self.bounds_capture,
                            format!("settings-plane-reauth-{}", pid.as_str()),
                            reauth_label,
                        );
                        c.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .pt(px(SPACE_2))
                                .border_t_1()
                                .border_color(t.grid_minor)
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_1))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(px(SPACE_2))
                                                .child(
                                                    div()
                                                        .text_size(px(TYPE_BADGE))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(t.ink_muted)
                                                        .child("ACCOUNT & MODELS"),
                                                )
                                                .when(live_model_count > 0, |row| {
                                                    row.child(
                                                        mono_label(TYPE_BADGE, t.ink_secondary)
                                                            .child(format!(
                                                                "{live_model_count} models"
                                                            )),
                                                    )
                                                })
                                                .when(is_antigravity, |row| {
                                                    row.child(
                                                        div()
                                                            .id("settings-plane-isolated-profile-note")
                                                            .debug_selector(|| {
                                                                "settings-plane-isolated-profile-note"
                                                                    .to_owned()
                                                            })
                                                            .max_w_full()
                                                            .min_w_0()
                                                            .truncate()
                                                            .px(px(SPACE_2))
                                                            .py(px(SPACE_HALF))
                                                            .rounded(px(RADIUS_PILL))
                                                            .bg(t.well)
                                                            .border_1()
                                                            .border_color(t.grid_minor)
                                                            .text_size(px(TYPE_BADGE))
                                                            .text_color(t.ink_muted)
                                                            .tooltip(studio_tooltip(
                                                                t,
                                                                "Uses Skarn's isolated Antigravity profile so signing in or switching accounts won't affect Antigravity Desktop.",
                                                            ))
                                                            .child("Isolated Skarn profile"),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .max_w_full()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .child(
                                                    div()
                                                        .debug_selector({
                                                            let id = pid.as_str().to_owned();
                                                            move || {
                                                                format!(
                                                                    "settings-plane-reauth-{id}"
                                                                )
                                                            }
                                                        })
                                                        .child(
                                                            StudioButton::new(
                                                                SharedString::from(format!(
                                                                    "settings-plane-reauth-{}",
                                                                    pid.as_str()
                                                                )),
                                                                reauth_label,
                                                                t,
                                                                ButtonVariant::Hairline,
                                                                Some(if is_antigravity {
                                                                    StudioIcon::Globe
                                                                } else {
                                                                    StudioIcon::Terminal
                                                                }),
                                                                local_only
                                                                    || is_login_pending
                                                                    || is_agy_login_active,
                                                            )
                                                            .h(px(CONTROL_H_SM))
                                                            .px(px(SPACE_2))
                                                            .text_size(px(TYPE_META))
                                                            .tooltip(studio_tooltip(
                                                                t,
                                                                if local_only {
                                                                    "Disabled in Local-only privacy mode"
                                                                } else if is_agy_login_active {
                                                                    "Finish or cancel the sign-in flow above"
                                                                } else if is_login_pending {
                                                                    "Sign-in already open in Terminal"
                                                                } else if is_antigravity
                                                                    && is_authenticated
                                                                {
                                                                    "Switch account inside Skarn's isolated Antigravity profile"
                                                                } else if is_antigravity {
                                                                    "Sign in inside Skarn's isolated Antigravity profile"
                                                                } else if is_authenticated {
                                                                    "Switch account in Terminal"
                                                                } else {
                                                                    "Sign in in Terminal"
                                                                },
                                                            ))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    if local_only
                                                                        || is_login_pending
                                                                        || is_agy_login_active
                                                                    {
                                                                        return;
                                                                    }
                                                                    let target = pid_reauth.clone();
                                                                    let bridge =
                                                                        this.bridge.clone();
                                                                    cx.defer(move |cx| {
                                                                        let _ = bridge.update(
                                                                            cx,
                                                                            |b, cx| {
                                                                                b.login_plane_cli_with_cx(
                                                                                    target, cx,
                                                                                )
                                                                            },
                                                                        );
                                                                    });
                                                                },
                                                            )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .debug_selector({
                                                            let id = pid.as_str().to_owned();
                                                            move || {
                                                                format!(
                                                                    "settings-plane-refresh-models-{id}"
                                                                )
                                                            }
                                                        })
                                                        .child(
                                                            if is_models_refreshing {
                                                                div()
                                                                    .id(SharedString::from(format!(
                                                                        "settings-plane-refresh-models-{}",
                                                                        pid.as_str()
                                                                    )))
                                                                    .h(px(CONTROL_H_SM))
                                                                    .px(px(SPACE_2))
                                                                    .rounded(px(RADIUS_SM))
                                                                    .bg(t.surface)
                                                                    .border_1()
                                                                    .border_color(t.grid_minor)
                                                                    .opacity(0.8)
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(SPACE_1))
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(px(TYPE_META))
                                                                    .text_color(t.pyrite)
                                                                    .child(spinner_icon(
                                                                        SharedString::from(format!(
                                                                            "settings-plane-refresh-spin-{}",
                                                                            pid.as_str()
                                                                        )),
                                                                        ICON_XS,
                                                                        t.pyrite,
                                                                        true,
                                                                        cx.reduce_motion(),
                                                                    ))
                                                                    .child("Refreshing…")
                                                                    .into_any_element()
                                                            } else {
                                                                StudioButton::new(
                                                                    SharedString::from(format!(
                                                                        "settings-plane-refresh-models-{}",
                                                                        pid.as_str()
                                                                    )),
                                                                    "Refresh models",
                                                                    t,
                                                                    ButtonVariant::Hairline,
                                                                    Some(StudioIcon::Refresh),
                                                                    false,
                                                                )
                                                                .h(px(CONTROL_H_SM))
                                                                .px(px(SPACE_2))
                                                                .text_size(px(TYPE_META))
                                                                .tooltip(studio_tooltip(
                                                                    t,
                                                                    "Re-check login state & live models off-thread",
                                                                ))
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        let target =
                                                                            pid_refresh_models
                                                                                .clone();
                                                                        let bridge =
                                                                            this.bridge.clone();
                                                                        cx.defer(move |cx| {
                                                                            let _ = bridge.update(
                                                                                cx,
                                                                                |b, cx| {
                                                                                    b.refresh_plane_models_with_cx(
                                                                                        Some(target),
                                                                                        cx,
                                                                                    )
                                                                                },
                                                                            );
                                                                        });
                                                                    },
                                                                ))
                                                                .into_any_element()
                                                            },
                                                        ),
                                                ),
                                        ),
                                )
                                .when_some(
                                    refresh_status_line.zip(refresh_status_color),
                                    |box_el, (status_msg, color)| {
                                        box_el.child(
                                            mono_label(TYPE_BADGE, color)
                                                .debug_selector({
                                                    let id = pid.as_str().to_owned();
                                                    move || {
                                                        format!(
                                                            "settings-plane-refresh-status-{id}"
                                                        )
                                                    }
                                                })
                                                .w_full()
                                                .min_w_0()
                                                .child(status_msg),
                                        )
                                    },
                                ),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pt(px(SPACE_2))
                            .border_t_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(
                                div()
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_muted)
                                    .child("BINARY PATH OVERRIDE (OPTIONAL)"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .when_some(path_input, |row, inp| {
                                        row.child(
                                            div()
                                                .flex_1()
                                                .min_w(px(160.0))
                                                .overflow_hidden()
                                                .child(inp),
                                        )
                                    })
                                    .child(
                                        StudioButton::new(
                                            SharedString::from(format!(
                                                "settings-plane-browse-path-{}",
                                                pid.as_str()
                                            )),
                                            "Browse…",
                                            t,
                                            ButtonVariant::Hairline,
                                            Some(StudioIcon::Folder),
                                            false,
                                        )
                                        .h(px(CONTROL_H_SM))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let rx = cx.prompt_for_paths(PathPromptOptions {
                                                files: true,
                                                directories: false,
                                                multiple: false,
                                                prompt: Some("Select CLI Binary".into()),
                                            });
                                            let target = pid_browse.clone();
                                            let inp_opt = path_input_for_browse.clone();
                                            let bridge = this.bridge.clone();
                                            cx.spawn(async move |_, cx: &mut AsyncApp| {
                                                if let Ok(Ok(Some(paths))) = rx.await {
                                                    if let Some(path) = paths.into_iter().next() {
                                                        let clean = skarn_fs::display_path(&path);
                                                        if let Some(inp) = inp_opt {
                                                            let clean_val = clean.clone();
                                                            inp.update(cx, |i, cx| {
                                                                i.set_value(clean_val, cx)
                                                            });
                                                        }
                                                        let _ = bridge.update(cx, |b, cx| {
                                                            b.save_plane_binary_override(
                                                                target,
                                                                Some(clean),
                                                                cx,
                                                            )
                                                        });
                                                    }
                                                }
                                            })
                                            .detach();
                                        })),
                                    )
                                    .child(
                                        StudioButton::new(
                                            SharedString::from(format!(
                                                "settings-plane-save-path-{}",
                                                pid.as_str()
                                            )),
                                            "Save",
                                            t,
                                            ButtonVariant::Accent,
                                            None,
                                            false,
                                        )
                                        .h(px(CONTROL_H_SM))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let val = path_input_for_save
                                                .as_ref()
                                                .map(|inp| inp.read(cx).value().to_string());
                                            let target = pid_save.clone();
                                            let _ = this.bridge.update(cx, |b, cx| {
                                                b.save_plane_binary_override(target, val, cx)
                                            });
                                        })),
                                    )
                                    .child(
                                        StudioButton::new(
                                            SharedString::from(format!(
                                                "settings-plane-clear-path-{}",
                                                pid.as_str()
                                            )),
                                            "Clear",
                                            t,
                                            ButtonVariant::Hairline,
                                            None,
                                            !has_override,
                                        )
                                        .h(px(CONTROL_H_SM))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(ref inp) = path_input_for_clear {
                                                inp.update(cx, |i, cx| i.set_value("", cx));
                                            }
                                            let target = pid_clear.clone();
                                            let _ = this.bridge.update(cx, |b, cx| {
                                                b.save_plane_binary_override(target, None, cx)
                                            });
                                        })),
                                    ),
                            ),
                    )
                    .when(is_installed && !is_installing && !is_uninstalling, |col| {
                        col.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .pt(px(SPACE_2))
                                .border_t_1()
                                .border_color(t.grid_minor)
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_2))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .text_size(px(TYPE_BADGE))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.ink_muted)
                                                .child("UNINSTALL"),
                                        )
                                        .when(uninstall_confirm.is_none(), |row| {
                                            row.child(
                                                div()
                                                    .debug_selector({
                                                        let id = pid.as_str().to_owned();
                                                        move || {
                                                            format!("settings-plane-uninstall-{id}")
                                                        }
                                                    })
                                                    .child(
                                                        StudioButton::new(
                                                            SharedString::from(format!(
                                                                "settings-plane-uninstall-{}",
                                                                pid.as_str()
                                                            )),
                                                            "Uninstall",
                                                            t,
                                                            ButtonVariant::Ghost,
                                                            Some(StudioIcon::Trash),
                                                            is_streaming,
                                                        )
                                                        .h(px(CONTROL_H_SM))
                                                        .px(px(SPACE_2))
                                                        .text_size(px(TYPE_META))
                                                        .text_color(if is_streaming {
                                                            t.ink_disabled
                                                        } else {
                                                            t.err
                                                        })
                                                        .tooltip(studio_tooltip(
                                                            t,
                                                            if is_streaming {
                                                                "Wait for active turn to finish before uninstalling"
                                                            } else {
                                                                "Remove this local CLI installation"
                                                            },
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                if is_streaming {
                                                                    return;
                                                                }
                                                                let preview = this.bridge.read_with(
                                                                    cx,
                                                                    |b, _| {
                                                                        b.preview_plane_uninstall(
                                                                            &pid_uninstall_open,
                                                                        )
                                                                    },
                                                                );
                                                                this.confirm_uninstall_targets
                                                                    .insert(
                                                                        pid_uninstall_open.clone(),
                                                                        preview,
                                                                    );
                                                                cx.notify();
                                                            },
                                                        )),
                                                    ),
                                            )
                                        }),
                                )
                                .when_some(uninstall_confirm, |box_el, target_res| {
                                    match target_res {
                                        Ok(target_label) => box_el.child(
                                            div()
                                                .debug_selector({
                                                    let id = pid.as_str().to_owned();
                                                    move || {
                                                        format!(
                                                            "settings-plane-uninstall-confirm-strip-{id}"
                                                        )
                                                    }
                                                })
                                                .w_full()
                                                .min_w_0()
                                                .px(px(SPACE_2))
                                                .py(px(SPACE_2))
                                                .rounded(px(concentric_radius(RADIUS_SM, SPACE_1)))
                                                .bg(t.err_well)
                                                .border_1()
                                                .border_color(t.err.alpha(0.4))
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(SPACE_2))
                                                .child(
                                                    mono_label(TYPE_BADGE, t.err)
                                                        .flex_1()
                                                        .min_w(px(160.0))
                                                        .child(format!("Remove {target_label}?")),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(SPACE_1))
                                                        .child(
                                                            StudioButton::new(
                                                                SharedString::from(format!(
                                                                    "settings-plane-uninstall-confirm-{}",
                                                                    pid.as_str()
                                                                )),
                                                                "Confirm uninstall",
                                                                t,
                                                                ButtonVariant::Danger,
                                                                None,
                                                                false,
                                                            )
                                                            .h(px(CONTROL_H_XS))
                                                            .px(px(SPACE_2))
                                                            .text_size(px(TYPE_META))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.confirm_uninstall_targets
                                                                        .remove(
                                                                            &pid_uninstall_confirm,
                                                                        );
                                                                    let target =
                                                                        pid_uninstall_confirm
                                                                            .clone();
                                                                    let bridge =
                                                                        this.bridge.clone();
                                                                    cx.defer(move |cx| {
                                                                        let _ = bridge.update(
                                                                            cx,
                                                                            |b, cx| {
                                                                                b.uninstall_plane_cli_with_cx(
                                                                                    target, cx,
                                                                                )
                                                                            },
                                                                        );
                                                                    });
                                                                    cx.notify();
                                                                },
                                                            )),
                                                        )
                                                        .child(
                                                            StudioButton::new(
                                                                SharedString::from(format!(
                                                                    "settings-plane-uninstall-cancel-{}",
                                                                    pid.as_str()
                                                                )),
                                                                "Cancel",
                                                                t,
                                                                ButtonVariant::Ghost,
                                                                None,
                                                                false,
                                                            )
                                                            .h(px(CONTROL_H_XS))
                                                            .px(px(SPACE_2))
                                                            .text_size(px(TYPE_META))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.confirm_uninstall_targets
                                                                        .remove(
                                                                            &pid_uninstall_cancel,
                                                                        );
                                                                    cx.notify();
                                                                },
                                                            )),
                                                        ),
                                                ),
                                        ),
                                        Err(refusal_msg) => box_el.child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .px(px(SPACE_2))
                                                .py(px(SPACE_1))
                                                .rounded(px(concentric_radius(RADIUS_SM, SPACE_1)))
                                                .bg(t.err_well)
                                                .border_1()
                                                .border_color(t.err.alpha(0.35))
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(SPACE_2))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w(px(160.0))
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(t.err)
                                                        .child(refusal_msg),
                                                )
                                                .child(
                                                    StudioButton::new(
                                                        SharedString::from(format!(
                                                            "settings-plane-uninstall-dismiss-{}",
                                                            pid.as_str()
                                                        )),
                                                        "Dismiss",
                                                        t,
                                                        ButtonVariant::Ghost,
                                                        None,
                                                        false,
                                                    )
                                                    .h(px(CONTROL_H_XS))
                                                    .px(px(SPACE_2))
                                                    .text_size(px(TYPE_META))
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.confirm_uninstall_targets
                                                                .remove(&pid_uninstall_cancel);
                                                            cx.notify();
                                                        },
                                                    )),
                                                ),
                                        ),
                                    }
                                }),
                        )
                    })
                });

            #[cfg(test)]
            let card = card.child(probe_card(
                self.bounds_capture.clone(),
                match plane_kind {
                    PlaneKind::AntigravityAcp => "providers.plane.antigravity",
                    PlaneKind::ClaudeAgentCli => "providers.plane.claude_agent",
                    PlaneKind::CodexAppServer => "providers.plane.codex",
                    PlaneKind::GeminiCliAcp => "providers.plane.gemini_cli",
                    _ => "providers.plane.other",
                },
            ));
            card
        });

        let section = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(header)
            .child(install_location_bar)
            .children(rows);
        #[cfg(test)]
        let section = section.child(probe_card(
            self.bounds_capture.clone(),
            "providers.coding_planes_section",
        ));
        section
    }

    fn render_providers_tab(&mut self, t: StudioTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (status, is_connecting, feedback, models, active_model_id) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.api_key_status(),
                    b.is_provider_connecting,
                    b.provider_feedback.clone(),
                    b.available_models(),
                    b.effective_model_id(),
                )
            });

        let (badge_label, badge_bg, badge_fg) = if status.connected {
            ("Connected", t.ok_well, t.ok)
        } else if status.has_key {
            ("Key saved", t.warn_well, t.warn)
        } else {
            ("Not configured", t.surface_3, t.ink_muted)
        };

        let status_detail = match &status.key_hint {
            Some(hint) => format!(
                "Keyring ({hint}) · {}",
                if status.base_url.is_empty() {
                    "No endpoint set"
                } else {
                    status.base_url.as_str()
                }
            ),
            None => SETTINGS_PROVIDERS_KEY_NOTE.to_string(),
        };

        let status_card = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_SM))
            .bg(t.elevated)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(SPACE_3))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_HALF))
                    .min_w(px(180.0))
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(TYPE_COMPACT))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child("Active provider connection"),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(badge_bg)
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(badge_fg)
                                    .child(badge_label),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_muted)
                            .child(status_detail),
                    ),
            )
            .when(status.has_key || status.connected, |row| {
                row.child(
                    StudioButton::new(
                        "settings-disconnect-btn",
                        "Disconnect",
                        t,
                        ButtonVariant::Danger,
                        Some(StudioIcon::Trash),
                        is_connecting,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.bridge.update(cx, |b, cx| b.disconnect_provider(cx));
                    })),
                )
            });
        #[cfg(test)]
        let status_card = status_card.child(probe_card(
            self.bounds_capture.clone(),
            "providers.status_card",
        ));

        let presets_section = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(TYPE_BADGE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.ink_muted)
                    .child("PROVIDER PRESETS"),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap(px(SPACE_2))
                    .children(PROVIDER_PRESETS.iter().map(|preset| {
                        let selected = self.selected_preset == Some(preset.id);
                        let card = div()
                            .id(SharedString::from(format!("preset-{}", preset.id)))
                            .relative()
                            .flex_1()
                            .min_w(px(160.0))
                            .max_w_full()
                            .overflow_hidden()
                            .p(px(SPACE_3))
                            .rounded(px(RADIUS_SM))
                            .bg(if selected {
                                t.surface_active
                            } else {
                                t.surface
                            })
                            .border_1()
                            .border_color(if selected { t.pyrite } else { t.grid_minor })
                            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_preset(preset, cx);
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_2))
                                            .child(render_brand_icon(
                                                brand_for_provider(preset.id),
                                                BRAND_MD,
                                                !t.variant.is_light(),
                                            ))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .text_size(px(TYPE_UI))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.ink_bright)
                                                    .child(preset.label),
                                            ),
                                    )
                                    .when(!preset.needs_key, |row| {
                                        row.child(
                                            mono_label(TYPE_BADGE, t.ok)
                                                .flex_shrink_0()
                                                .px(px(SPACE_1))
                                                .py(px(SPACE_HALF))
                                                .rounded(px(RADIUS_2))
                                                .bg(t.ok_well)
                                                .child("LOCAL"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_muted)
                                    .child(preset.detail),
                            );
                        #[cfg(test)]
                        let card = card.child(probe_card(
                            self.bounds_capture.clone(),
                            match preset.id {
                                "anthropic" => "providers.preset.anthropic",
                                "openai" => "providers.preset.openai",
                                "nvidia" => "providers.preset.nvidia",
                                "gemini" => "providers.preset.gemini",
                                "ollama" => "providers.preset.ollama",
                                _ => "providers.preset.custom",
                            },
                        ));
                        card
                    })),
            );
        #[cfg(test)]
        let presets_section = presets_section.child(probe_card(
            self.bounds_capture.clone(),
            "providers.presets_section",
        ));

        let fields_section = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_secondary)
                            .child("Base URL"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .child(self.base_url_input.clone()),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_secondary)
                                    .child("API Key (stored in OS keyring)"),
                            )
                            .child(
                                StudioButton::new(
                                    "settings-toggle-reveal-key",
                                    if self.reveal_key { "Hide" } else { "Show" },
                                    t,
                                    ButtonVariant::Hairline,
                                    Some(if self.reveal_key {
                                        StudioIcon::Lock
                                    } else {
                                        StudioIcon::Unlock
                                    }),
                                    false,
                                )
                                .h(px(crate::theme::CONTROL_H_XS))
                                .px(px(SPACE_2))
                                .text_size(px(TYPE_META))
                                .tooltip(studio_tooltip(
                                    t,
                                    if self.reveal_key {
                                        "Mask API key"
                                    } else {
                                        "Reveal API key"
                                    },
                                ))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.reveal_key = !this.reveal_key;
                                        let masked = !this.reveal_key;
                                        this.api_key_input.update(cx, |inp, cx| {
                                            inp.set_masked(masked, cx);
                                        });
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .child(self.api_key_input.clone()),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(SPACE_2))
                    .child({
                        let icon_el = if is_connecting {
                            spinner_icon(
                                "settings-test-connect-spinner",
                                ICON_MD,
                                t.ink_disabled,
                                true,
                                cx.reduce_motion(),
                            )
                        } else {
                            icon(StudioIcon::Check, ICON_MD, t.pyrite_ink).into_any_element()
                        };
                        StudioButton::new_with_icon_element(
                            "settings-test-connect-btn",
                            if is_connecting {
                                "Testing…"
                            } else {
                                "Test & Save"
                            },
                            t,
                            ButtonVariant::Accent,
                            icon_el,
                            is_connecting,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.connect_clicked(cx);
                        }))
                    }),
            );
        #[cfg(test)]
        let fields_section = fields_section.child(probe_card(
            self.bounds_capture.clone(),
            "providers.fields_section",
        ));

        let coding_planes_section = self.render_coding_planes_section(t, cx);

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_4))
            // Coding Planes section (above BYOK · Skarn Native)
            .child(coding_planes_section)
            .child(div().w_full().h(px(1.0)).flex_shrink_0().bg(t.grid_minor))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_HEADING))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child("BYOK · Skarn Native"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .child(SETTINGS_PROVIDERS_KEY_NOTE),
                    ),
            )
            // Connection status header card
            .child(status_card)
            // Provider preset grid (neutral cards — zero preselection bias)
            .child(presets_section)
            // Endpoint & masked API Key fields
            .child(fields_section)
            // Connection test feedback banner
            .when_some(feedback, |col, fb| {
                let callout = match fb {
                    Ok(msg) => StudioCallout::render(t, CalloutTone::Ok, msg, None, None),
                    Err(err) => StudioCallout::render(
                        t,
                        CalloutTone::Error,
                        "Connection failed",
                        Some(err.into()),
                        None,
                    ),
                };
                #[cfg(test)]
                let callout = callout.child(probe_card(
                    self.bounds_capture.clone(),
                    "providers.feedback_callout",
                ));
                col.child(callout)
            })
            // Default model selector (full catalog with live count & filter)
            .when(!models.is_empty(), |col| {
                let total_models = models.len();
                let filter_q = self.model_filter_query.trim().to_ascii_lowercase();
                let filtered_models: Vec<_> = if filter_q.is_empty() {
                    models
                } else {
                    models
                        .into_iter()
                        .filter(|m| {
                            m.display_name.to_ascii_lowercase().contains(&filter_q)
                                || m.id.to_ascii_lowercase().contains(&filter_q)
                        })
                        .collect()
                };
                let shown_models = filtered_models.len();
                let heading = if filter_q.is_empty() {
                    format!("DEFAULT MODEL ({total_models})")
                } else {
                    format!("DEFAULT MODEL ({shown_models} of {total_models})")
                };
                let show_filter = total_models > 8 || !filter_q.is_empty();
                let section = div()
                    .relative()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .pt(px(SPACE_1))
                    .border_t_1()
                    .border_color(t.grid_minor)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_muted)
                                    .child(heading),
                            )
                            .when(show_filter, |row| {
                                row.child(
                                    div()
                                        .w(px(200.0))
                                        .max_w_full()
                                        .min_w_0()
                                        .child(self.model_filter_input.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .when(filtered_models.is_empty(), |list| {
                                list.child(
                                    div()
                                        .py(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_muted)
                                        .child("No models match this filter."),
                                )
                            })
                            .children(filtered_models.into_iter().map(|m| {
                                let is_active = active_model_id.as_deref() == Some(m.id.as_str());
                                let model_id = m.id.clone();
                                div()
                                    .id(SharedString::from(format!("settings-model-{}", m.id)))
                                    .w_full()
                                    .min_w_0()
                                    .flex_shrink_0()
                                    .overflow_hidden()
                                    .h(px(28.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if is_active {
                                        t.surface_active
                                    } else {
                                        t.surface
                                    })
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let chosen = model_id.clone();
                                        this.bridge.update(cx, |b, cx| {
                                            b.select_model(chosen, cx);
                                        });
                                    }))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .text_color(if is_active {
                                                t.ink_bright
                                            } else {
                                                t.ink_primary
                                            })
                                            .child(m.display_name),
                                    )
                                    .when(is_active, |row| {
                                        row.child(div().flex_shrink_0().child(icon(
                                            StudioIcon::Check,
                                            ICON_SM,
                                            t.pyrite,
                                        )))
                                    })
                            })),
                    );
                #[cfg(test)]
                let section = section.child(probe_card(
                    self.bounds_capture.clone(),
                    "providers.models_section",
                ));
                col.child(section)
            })
    }

    fn render_appearance_tab(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (
            active_theme,
            default_view_mode,
            local_only,
            sound_cues_enabled,
            rich_composer_enabled,
            auto_open_task_list,
        ) = self.bridge.read_with(cx, |b, _| {
            (
                b.theme_variant,
                b.default_view_mode,
                b.local_only,
                b.sound_cues_enabled,
                b.rich_composer_enabled,
                b.auto_open_task_list,
            )
        });

        let local_only_card = StudioToggleRow::render(
            t,
            StudioIcon::Lock,
            if local_only { t.ok } else { t.ink_muted },
            if local_only { t.ok } else { t.grid_minor },
            "Local-only privacy mode",
            "Blocks cloud decision providers at the orchestrator boundary.",
            StudioButton::new(
                "settings-local-only-toggle",
                if local_only { "Enabled" } else { "Off" },
                t,
                if local_only {
                    ButtonVariant::Accent
                } else {
                    ButtonVariant::Hairline
                },
                None,
                false,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bridge.update(cx, |b, cx| {
                    b.set_local_only(!local_only, cx);
                });
            }))
            .into_any_element(),
        );
        #[cfg(test)]
        let local_only_card = local_only_card.child(probe_card(
            self.bounds_capture.clone(),
            "appearance.local_only_card",
        ));

        let sound_cues_card = StudioToggleRow::render(
            t,
            StudioIcon::Bell,
            if sound_cues_enabled {
                t.pyrite
            } else {
                t.ink_muted
            },
            if sound_cues_enabled {
                t.pyrite
            } else {
                t.grid_minor
            },
            "Notification sound cues",
            "Play subtle Windows system cues on turn completion, approvals, and workflow finish.",
            StudioButton::new(
                "settings-sound-cues-toggle",
                if sound_cues_enabled {
                    "Enabled"
                } else {
                    "Muted"
                },
                t,
                if sound_cues_enabled {
                    ButtonVariant::Accent
                } else {
                    ButtonVariant::Hairline
                },
                None,
                false,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bridge.update(cx, |b, cx| {
                    b.set_sound_cues_enabled(!sound_cues_enabled, cx);
                });
            }))
            .into_any_element(),
        );
        #[cfg(test)]
        let sound_cues_card = sound_cues_card.child(probe_card(
            self.bounds_capture.clone(),
            "appearance.sound_cues_card",
        ));

        let rich_composer_card = StudioToggleRow::render(
            t,
            StudioIcon::Code,
            if rich_composer_enabled {
                t.pyrite
            } else {
                t.ink_muted
            },
            if rich_composer_enabled {
                t.pyrite
            } else {
                t.grid_minor
            },
            "Rich text composer",
            "Live Markdown and code-block styling in the composer while sending exact plain text.",
            StudioButton::new(
                "settings-rich-composer-toggle",
                if rich_composer_enabled {
                    "Enabled"
                } else {
                    "Off"
                },
                t,
                if rich_composer_enabled {
                    ButtonVariant::Accent
                } else {
                    ButtonVariant::Hairline
                },
                None,
                false,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bridge.update(cx, |b, cx| {
                    b.set_rich_composer_enabled(!rich_composer_enabled, cx);
                });
            }))
            .into_any_element(),
        );
        #[cfg(test)]
        let rich_composer_card = rich_composer_card.child(probe_card(
            self.bounds_capture.clone(),
            "appearance.rich_composer_card",
        ));

        let auto_open_tasks_card = StudioToggleRow::render(
            t,
            StudioIcon::Check,
            if auto_open_task_list {
                t.pyrite
            } else {
                t.ink_muted
            },
            if auto_open_task_list {
                t.pyrite
            } else {
                t.grid_minor
            },
            "Auto-open task list",
            "Automatically reveal the right inspector Tasks tab when the agent creates a new checklist.",
            StudioButton::new(
                "settings-auto-open-tasks-toggle",
                if auto_open_task_list {
                    "Enabled"
                } else {
                    "Off"
                },
                t,
                if auto_open_task_list {
                    ButtonVariant::Accent
                } else {
                    ButtonVariant::Hairline
                },
                None,
                false,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bridge.update(cx, |b, cx| {
                    b.set_auto_open_task_list(!auto_open_task_list, cx);
                });
            }))
            .into_any_element(),
        );
        #[cfg(test)]
        let auto_open_tasks_card = auto_open_tasks_card.child(probe_card(
            self.bounds_capture.clone(),
            "appearance.auto_open_tasks_card",
        ));

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_5))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_HEADING))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child("Appearance & Behavior"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .child("Select a mineral palette and tune workspace behavior."),
                    ),
            )
            // Mineral theme selector
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("MINERAL THEME"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap(px(SPACE_3))
                            .children(ThemeVariant::ALL.into_iter().map(|variant| {
                                let preview = variant.palette();
                                let selected = variant == active_theme;
                                let card = div()
                                    .id(SharedString::from(format!(
                                        "theme-card-{}",
                                        variant.settings_key()
                                    )))
                                    .relative()
                                    .flex_1()
                                    .min_w(px(150.0))
                                    .overflow_hidden()
                                    .p(px(SPACE_3))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if selected {
                                        t.surface_active
                                    } else {
                                        t.surface
                                    })
                                    .border_1()
                                    .border_color(if selected { t.pyrite } else { t.grid_minor })
                                    .hover(|s| s.border_color(t.grid_intersect))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_col()
                                    .gap(px(SPACE_2))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| b.set_theme(variant, cx));
                                    }))
                                    // Mini swatch strip showing actual calibrated surface + accent
                                    .child(
                                        div()
                                            .h(px(24.0))
                                            .w_full()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .rounded(px(RADIUS_2))
                                            .bg(preview.ground)
                                            .border_1()
                                            .border_color(preview.grid_major)
                                            .px(px(SPACE_2))
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .w(px(10.0))
                                                    .h(px(10.0))
                                                    .rounded(px(RADIUS_PILL))
                                                    .bg(preview.pyrite),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .w(px(18.0))
                                                    .h(px(4.0))
                                                    .rounded(px(RADIUS_PILL))
                                                    .bg(preview.ink_primary),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .w(px(12.0))
                                                    .h(px(4.0))
                                                    .rounded(px(RADIUS_PILL))
                                                    .bg(preview.ok),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(SPACE_2))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .text_size(px(TYPE_UI))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.ink_bright)
                                                    .child(variant.label()),
                                            )
                                            .when(selected, |r| {
                                                r.child(div().flex_shrink_0().child(icon(
                                                    StudioIcon::Check,
                                                    ICON_SM,
                                                    t.pyrite,
                                                )))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_size(px(TYPE_META))
                                            .text_color(t.ink_muted)
                                            .child(variant.subtitle()),
                                    );
                                #[cfg(test)]
                                let card = card.child(probe_card(
                                    self.bounds_capture.clone(),
                                    match variant {
                                        ThemeVariant::BasaltDark => "appearance.theme.basalt",
                                        ThemeVariant::AlabasterDaylight => {
                                            "appearance.theme.alabaster"
                                        }
                                        ThemeVariant::CordieriteGalaxy => {
                                            "appearance.theme.cordierite"
                                        }
                                    },
                                ));
                                card
                            })),
                    ),
            )
            // Default transcript view mode
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("DEFAULT TRANSCRIPT VIEW MODE"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap(px(SPACE_2))
                            .children(TranscriptViewMode::ALL.into_iter().map(|mode| {
                                let selected = mode == default_view_mode;
                                let pill = div()
                                    .id(SharedString::from(format!("default-view-{}", mode.key())))
                                    .relative()
                                    .flex_shrink_0()
                                    .max_w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .h(px(30.0))
                                    .px(px(SPACE_3))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if selected {
                                        t.surface_active
                                    } else {
                                        t.surface
                                    })
                                    .border_1()
                                    .border_color(if selected { t.pyrite } else { t.grid_minor })
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_UI))
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if selected {
                                        t.ink_bright
                                    } else {
                                        t.ink_secondary
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.set_default_view_mode(mode, cx);
                                        });
                                    }))
                                    .child(mode.label());
                                #[cfg(test)]
                                let pill = pill.child(probe_card(
                                    self.bounds_capture.clone(),
                                    "appearance.view_mode_pill",
                                ));
                                pill
                            })),
                    ),
            )
            // Local-only privacy mode toggle
            .child(local_only_card)
            // Optional OS sound cues toggle
            .child(sound_cues_card)
            // Live Markdown / code styling toggle for composer
            .child(rich_composer_card)
            // Auto-open right inspector to Tasks when a checklist is created
            .child(auto_open_tasks_card)
    }

    fn render_workspace_tab(&self, t: StudioTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (active_project, is_scratch, is_trusted, permission_mode, startup_surface) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.active_project(),
                    b.is_scratch_mode(),
                    b.is_active_workspace_trusted(),
                    b.permission_mode,
                    b.startup_surface,
                )
            });
        let (project_name, project_path) = match active_project {
            Some(proj) => (proj.name, proj.root),
            None => (
                "No project open".to_string(),
                "Open a folder to configure project trust settings.".to_string(),
            ),
        };
        let trust_root = project_path.clone();
        let trust_root_for_perm = project_path.clone();

        let project_card = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_SM))
            .bg(t.elevated)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .child(
                div()
                    .text_size(px(TYPE_BADGE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.ink_muted)
                    .child("ACTIVE FOLDER"),
            )
            .child(
                div()
                    .text_size(px(TYPE_COMPACT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.ink_bright)
                    .child(project_name),
            )
            .child(
                div()
                    .truncate()
                    .font_family(FONT_MONO)
                    .text_size(px(TYPE_META))
                    .text_color(t.ink_muted)
                    .child(project_path),
            );
        #[cfg(test)]
        let project_card = project_card.child(probe_card(
            self.bounds_capture.clone(),
            "workspace.project_card",
        ));

        let trust_card = StudioToggleRow::render(
            t,
            StudioIcon::Shield,
            if is_trusted && !is_scratch {
                t.ok
            } else {
                t.ink_muted
            },
            if is_trusted && !is_scratch {
                t.ok
            } else {
                t.grid_minor
            },
            "Trust this workspace",
            "Allow automatic edits, shell commands, workflows, and language servers in this folder.",
            StudioButton::new(
                "settings-workspace-trust-toggle",
                if is_trusted && !is_scratch {
                    "Trusted"
                } else {
                    "Untrusted"
                },
                t,
                if is_trusted && !is_scratch {
                    ButtonVariant::Accent
                } else {
                    ButtonVariant::Hairline
                },
                None,
                is_scratch,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if is_scratch {
                    return;
                }
                let root = trust_root.clone();
                this.bridge.update(cx, |b, cx| {
                    if is_trusted {
                        b.revoke_workspace_trust_path(&root, cx);
                    } else {
                        b.trust_workspace_path(&root, cx);
                    }
                });
            }))
            .into_any_element(),
        );
        #[cfg(test)]
        let trust_card = trust_card.child(probe_card(
            self.bounds_capture.clone(),
            "workspace.trust_card",
        ));

        let permissions_card = div()
            .id("settings-workspace-permissions-card")
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_SM))
            .bg(t.elevated)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .text_size(px(TYPE_BADGE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.ink_muted)
                    .child("PERMISSION MODE"),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .children(PERMISSION_MODE_OPTIONS.into_iter().enumerate().map(
                        |(idx, (opt_mode, ic, title, desc))| {
                            let selected = permission_mode == opt_mode;
                            let is_autopilot = opt_mode == skarn_protocol::AgentModeDto::Autopilot;
                            let needs_trust = matches!(
                                opt_mode,
                                skarn_protocol::AgentModeDto::Auto
                                    | skarn_protocol::AgentModeDto::Autopilot
                            ) && !is_scratch
                                && !is_trusted;
                            let row_fg = if selected && is_autopilot {
                                t.warn
                            } else if selected {
                                t.pyrite
                            } else if needs_trust {
                                t.ink_muted
                            } else {
                                t.ink_primary
                            };
                            let row_bg = if selected && is_autopilot {
                                t.warn_well
                            } else if selected {
                                t.surface_active
                            } else {
                                t.surface
                            };
                            let row_border = if selected && is_autopilot {
                                t.warn.alpha(0.7)
                            } else if selected {
                                t.pyrite
                            } else {
                                t.grid_minor
                            };
                            div()
                                .id(("settings-workspace-perm-opt", idx))
                                .w_full()
                                .min_w_0()
                                .px(px(SPACE_3))
                                .py(px(SPACE_2))
                                .rounded(px(RADIUS_SM))
                                .bg(row_bg)
                                .border_1()
                                .border_color(row_border)
                                .cursor_pointer()
                                .hover(|s| s.bg(t.surface_hover))
                                .when(needs_trust, |el| el.opacity(0.75))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_2))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if needs_trust {
                                        this.pending_trust_prompt_mode = Some(opt_mode);
                                        cx.notify();
                                        return;
                                    }
                                    this.pending_trust_prompt_mode = None;
                                    this.bridge.update(cx, |b, cx| {
                                        b.set_permission_mode(opt_mode, cx);
                                    });
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_2))
                                        .child(icon(ic, ICON_SM, row_fg))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(px(SPACE_HALF))
                                                .child(
                                                    div()
                                                        .text_size(px(TYPE_META))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(row_fg)
                                                        .child(title),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(TYPE_BADGE))
                                                        .line_height(lh_ui(TYPE_BADGE))
                                                        .text_color(t.ink_muted)
                                                        .child(desc),
                                                ),
                                        ),
                                )
                                .when(selected, |el| {
                                    el.child(icon(
                                        StudioIcon::Check,
                                        ICON_SM,
                                        if is_autopilot { t.warn } else { t.pyrite },
                                    ))
                                })
                        },
                    ))
                    .when_some(
                        self.pending_trust_prompt_mode
                            .filter(|_| !is_scratch && !is_trusted),
                        |col, requested_mode| {
                            let root_to_trust = trust_root_for_perm.clone();
                            col.child(
                                div()
                                    .id("settings-workspace-perm-trust-prompt")
                                    .w_full()
                                    .min_w_0()
                                    .mt(px(SPACE_1))
                                    .p(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(t.warn_well)
                                    .border_1()
                                    .border_color(t.warn.alpha(0.55))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_primary)
                                            .child(
                                                "This folder is untrusted. Trust it to enable Auto or Autopilot.",
                                            ),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "settings-workspace-perm-trust-btn",
                                            "Trust folder",
                                            t,
                                            ButtonVariant::Accent,
                                            Some(StudioIcon::Shield),
                                            false,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.pending_trust_prompt_mode = None;
                                            let root = root_to_trust.clone();
                                            this.bridge.update(cx, |b, cx| {
                                                b.trust_workspace_path(&root, cx);
                                                b.set_permission_mode(requested_mode, cx);
                                            });
                                            cx.notify();
                                        })),
                                    ),
                            )
                        },
                    ),
            );

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_4))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_HEADING))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child("Project / Workspace"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .child(
                                "Choose Review, Auto, or Autopilot. Trust an open project folder before enabling Auto or Autopilot inside it.",
                            ),
                    ),
            )
            .child(project_card)
            .child(
                div()
                    .id("settings-workspace-startup-mode-card")
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .p(px(SPACE_3))
                    .rounded(px(RADIUS_SM))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .child(
                                div()
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_muted)
                                    .child("STARTUP MODE"),
                            )
                            .child(
                                div()
                                    .text_size(px(TYPE_META))
                                    .line_height(lh_ui(TYPE_META))
                                    .text_color(t.ink_secondary)
                                    .child(
                                        "Choose which view opens when Skarn launches. You can still toggle panes anytime from the top bar.",
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-workspace-startup-mode")
                            .w_full()
                            .min_w_0()
                            .p(px(SPACE_1))
                            .rounded(px(RADIUS_SM))
                            .bg(t.well)
                            .border_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .flex_wrap()
                            .gap(px(SPACE_1))
                            .children(StartupSurface::ALL.into_iter().map(|surface| {
                                let selected = surface == startup_surface;
                                let seg_id = format!("startup-mode-{}", surface.key());
                                let seg = div()
                                    .id(SharedString::from(seg_id.clone()))
                                    .debug_selector({
                                        let id = seg_id.clone();
                                        move || id.clone()
                                    })
                                    .relative()
                                    .flex_1()
                                    .min_w(px(108.0))
                                    .h(px(CONTROL_H_SM))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(if selected {
                                        t.surface_active
                                    } else {
                                        t.surface.alpha(0.0)
                                    })
                                    .border_1()
                                    .border_color(if selected {
                                        t.pyrite
                                    } else {
                                        t.surface.alpha(0.0)
                                    })
                                    .when(!selected, |el| el.hover(|s| s.bg(t.surface_hover)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(SPACE_1))
                                    .tooltip(studio_tooltip(t, surface.subtitle()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.set_startup_surface(surface, cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(TYPE_META))
                                            .font_weight(if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if selected {
                                                t.ink_bright
                                            } else {
                                                t.ink_secondary
                                            })
                                            .child(surface.label()),
                                    );
                                #[cfg(test)]
                                record_probe_label(
                                    &self.bounds_capture,
                                    format!("workspace.startup.{}", surface.key()),
                                    surface.label(),
                                );
                                #[cfg(test)]
                                let seg = seg.child(probe_card(
                                    self.bounds_capture.clone(),
                                    match surface {
                                        StartupSurface::Agents => "workspace.startup.agents",
                                        StartupSurface::Editor => "workspace.startup.editor",
                                        StartupSurface::Both => "workspace.startup.both",
                                    },
                                ));
                                seg
                            })),
                    ),
            )
            .child(trust_card)
            .child(permissions_card)
    }

    fn render_cli_updates_section(
        &self,
        t: StudioTheme,
        local_only: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_dark = !t.variant.is_light();
        let (planes, checking, streaming_set) = self.bridge.read_with(cx, |b, _| {
            let coding: Vec<MergedPlaneView> = b
                .merged_planes()
                .into_iter()
                .filter(|p| !p.descriptor.id.is_native_skarn())
                .collect();
            let streaming_set: HashSet<PlaneId> = coding
                .iter()
                .filter(|p| b.is_plane_streaming(&p.descriptor.id))
                .map(|p| p.descriptor.id.clone())
                .collect();
            (coding, b.is_plane_updates_checking(), streaming_set)
        });

        let check_icon = if checking {
            spinner_icon(
                "settings-cli-check-spinner",
                ICON_SM,
                t.ink_disabled,
                true,
                cx.reduce_motion(),
            )
        } else {
            icon(
                StudioIcon::Refresh,
                ICON_SM,
                if local_only {
                    t.ink_disabled
                } else {
                    t.ink_primary
                },
            )
            .into_any_element()
        };

        let header = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap(px(SPACE_2))
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.0))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_HALF))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_COMPACT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child("Coding Plane CLIs"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_META))
                            .line_height(lh_ui(TYPE_META))
                            .text_color(t.ink_secondary)
                            .child(SETTINGS_CLI_UPDATES_NOTE),
                    ),
            )
            .child(
                StudioButton::new_with_icon_element(
                    "settings-check-cli-updates-btn",
                    if checking {
                        "Checking…"
                    } else {
                        "Check CLI Updates"
                    },
                    t,
                    ButtonVariant::Hairline,
                    check_icon,
                    local_only || checking,
                )
                .tooltip(studio_tooltip(
                    t,
                    if local_only {
                        "Disabled in Local-only privacy mode"
                    } else {
                        "Check official release metadata for installed coding CLIs"
                    },
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this
                        .bridge
                        .update(cx, |b, cx| b.check_plane_updates_with_cx(cx));
                })),
            );

        let rows = planes.into_iter().map(|merged| {
            let plane = &merged.descriptor;
            let pid = plane.id.clone();
            let pid_btn = pid.clone();
            let plane_kind = plane.kind;
            let is_installed = merged.is_installed();
            let label = plane_settings_label(plane).to_string();
            let is_streaming = streaming_set.contains(&pid);

            let (status_label, status_bg, status_fg, show_spinner) = if !is_installed {
                ("Not installed", t.surface_3, t.ink_muted, false)
            } else {
                match merged.update_state {
                    PlaneUpdateState::Checking => ("Checking…", t.surface_3, t.ink_secondary, true),
                    PlaneUpdateState::Updating => ("Updating…", t.tint_accent, t.pyrite, true),
                    PlaneUpdateState::UpToDate | PlaneUpdateState::Updated => {
                        ("Up to date", t.ok_well, t.ok, false)
                    }
                    PlaneUpdateState::UpdateAvailable => {
                        ("Update available", t.tint_accent, t.pyrite, false)
                    }
                    PlaneUpdateState::ManualRequired => {
                        ("Manual update", t.warn_well, t.warn, false)
                    }
                    PlaneUpdateState::Failed => ("Failed", t.err_well, t.err, false),
                    PlaneUpdateState::Unknown => ("Not checked", t.surface_3, t.ink_muted, false),
                }
            };

            let version_text = if !is_installed {
                "—".to_string()
            } else {
                match (
                    merged.installed_version.as_deref(),
                    merged.latest_version.as_deref(),
                ) {
                    (Some(cur), Some(lat)) if cur != lat => format!("v{cur} → v{lat}"),
                    (Some(cur), _) => format!("v{cur}"),
                    (None, Some(lat)) => format!("→ v{lat}"),
                    (None, None) => "—".to_string(),
                }
            };

            let can_update = is_installed
                && matches!(
                    merged.update_state,
                    PlaneUpdateState::UpdateAvailable | PlaneUpdateState::Failed
                )
                && merged.can_self_update;
            let is_retry = merged.update_state == PlaneUpdateState::Failed;
            let manual_cmd = (merged.update_state == PlaneUpdateState::ManualRequired)
                .then(|| merged.manual_command.clone())
                .flatten();

            let card = div()
                .id(SharedString::from(format!(
                    "settings-cli-upd-row-{}",
                    pid.as_str()
                )))
                .relative()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .overflow_hidden()
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .rounded(px(RADIUS_SM))
                .bg(t.elevated)
                .border_1()
                .border_color(t.grid_minor)
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(render_brand_icon(
                                    brand_for_plane(plane_kind),
                                    BRAND_MD,
                                    is_dark,
                                ))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(TYPE_UI))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ink_bright)
                                        .child(label),
                                )
                                .child(
                                    mono_metric(TYPE_BADGE, t.ink_muted)
                                        .flex_shrink_0()
                                        .child(version_text),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_HALF))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(status_bg)
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(status_fg)
                                        .when(show_spinner, |badge| {
                                            badge.child(spinner_icon(
                                                SharedString::from(format!(
                                                    "settings-cli-row-spin-{}",
                                                    pid.as_str()
                                                )),
                                                ICON_XS,
                                                status_fg,
                                                true,
                                                cx.reduce_motion(),
                                            ))
                                        })
                                        .child(status_label),
                                )
                                .when(can_update, |acts| {
                                    let upd_disabled = is_streaming || local_only;
                                    acts.child(
                                        StudioButton::new(
                                            SharedString::from(format!(
                                                "settings-cli-update-btn-{}",
                                                pid.as_str()
                                            )),
                                            if is_retry { "Retry" } else { "Update" },
                                            t,
                                            if is_retry {
                                                ButtonVariant::Hairline
                                            } else {
                                                ButtonVariant::Accent
                                            },
                                            None,
                                            upd_disabled,
                                        )
                                        .h(px(CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .tooltip(studio_tooltip(
                                            t,
                                            if local_only {
                                                "Disabled in Local-only privacy mode"
                                            } else if is_streaming {
                                                "Wait for active turn to finish"
                                            } else {
                                                "Update in place inside the plane's install directory"
                                            },
                                        ))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                let target = pid_btn.clone();
                                                let _ = this.bridge.update(cx, |b, cx| {
                                                    b.update_plane_cli_with_cx(target, cx)
                                                });
                                            }),
                                        ),
                                    )
                                }),
                        ),
                )
                .when_some(manual_cmd, |col, cmd| {
                    let cmd_copy = cmd.clone();
                    col.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_1))
                            .child(
                                mono_label(TYPE_BADGE, t.ink_secondary)
                                    .flex_1()
                                    .min_w(px(140.0))
                                    .truncate()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(concentric_radius(RADIUS_SM, SPACE_1)))
                                    .bg(t.well)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .child(cmd),
                            )
                            .child(
                                StudioButton::new(
                                    SharedString::from(format!(
                                        "settings-cli-manual-copy-{}",
                                        pid.as_str()
                                    )),
                                    "Copy",
                                    t,
                                    ButtonVariant::Hairline,
                                    Some(StudioIcon::Copy),
                                    false,
                                )
                                .h(px(CONTROL_H_XS))
                                .px(px(SPACE_2))
                                .text_size(px(TYPE_META))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        copy_text_with_toast(
                                            &this.bridge,
                                            cmd_copy.clone(),
                                            "Update command copied",
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    )
                });
            #[cfg(test)]
            let card = card.child(probe_card(
                self.bounds_capture.clone(),
                match plane_kind {
                    PlaneKind::AntigravityAcp => "updates.cli.antigravity",
                    PlaneKind::ClaudeAgentCli => "updates.cli.claude_agent",
                    PlaneKind::CodexAppServer => "updates.cli.codex",
                    PlaneKind::GeminiCliAcp => "updates.cli.gemini_cli",
                    _ => "updates.cli.other",
                },
            ));
            card
        });

        let section = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(header)
            .children(rows);
        #[cfg(test)]
        let section = section.child(probe_card(
            self.bounds_capture.clone(),
            "updates.cli_section",
        ));
        section
    }

    fn render_release_notes_box(
        id: &'static str,
        notes: &str,
        max_h_px: f32,
        t: StudioTheme,
    ) -> gpui::AnyElement {
        div()
            .id(id)
            .w_full()
            .min_w_0()
            .max_h(px(max_h_px))
            .overflow_y_scroll()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(t.well)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .children(notes.lines().map(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    return div().h(px(SPACE_1)).flex_shrink_0().into_any_element();
                }
                let is_bullet = trimmed.starts_with("• ");
                let is_heading = !is_bullet
                    && matches!(
                        trimmed,
                        "Added" | "Fixed" | "Changed" | "Removed" | "Security"
                    );
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .when(is_bullet, |el| el.pl(px(SPACE_2)))
                    .text_size(px(if is_heading { TYPE_BADGE } else { TYPE_META }))
                    .font_weight(if is_heading {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_heading {
                        t.ink_bright
                    } else {
                        t.ink_secondary
                    })
                    .child(trimmed.to_string())
                    .into_any_element()
            }))
            .into_any_element()
    }

    fn render_updates_tab(&self, t: StudioTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (local_only, auto_check, status) = self.bridge.read_with(cx, |b, _| {
            (
                b.local_only,
                b.check_updates_on_startup,
                b.update_status.clone(),
            )
        });

        let is_busy = matches!(
            status,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::Installing
        );

        let status_callout = match &status {
            UpdateStatus::Idle => None,
            UpdateStatus::Checking => Some((
                CalloutTone::Info,
                "Checking for updates…".to_string(),
                Some(UPDATES_CHECKING_DETAIL.into()),
            )),
            UpdateStatus::UpToDate { checked_version } => Some((
                CalloutTone::Ok,
                "You are up to date".to_string(),
                Some(format!("Skarn v{checked_version} is up to date.")),
            )),
            UpdateStatus::UpdateAvailable(info) => Some((
                CalloutTone::Info,
                format!("Update available: {}", info.latest_tag),
                Some(if info.installer_available {
                    "Signed release is ready. Download & Install verifies the Ed25519 Minisign signature and SHA-256 before installing."
                        .to_string()
                } else {
                    format!(
                        "Release found at {}, but a signed package + SHA256SUMS.txt.minisig pair is not attached.",
                        info.release_url
                    )
                }),
            )),
            UpdateStatus::Downloading { downloaded, total } => {
                let detail = if *total > 0 {
                    let pct = (*downloaded as f64 / *total as f64 * 100.0).min(100.0);
                    format!("{pct:.0}% downloaded ({downloaded} / {total} bytes)")
                } else {
                    format!("{downloaded} bytes downloaded")
                };
                Some((
                    CalloutTone::Info,
                    "Downloading & verifying signature…".to_string(),
                    Some(detail),
                ))
            }
            UpdateStatus::Installing => Some((
                CalloutTone::Ok,
                "Launching installer…".to_string(),
                Some("Skarn will reopen automatically after the upgrade completes.".into()),
            )),
            UpdateStatus::RestartRequired { tag } => Some((
                CalloutTone::Ok,
                "Restart to finish update".to_string(),
                Some(format!(
                    "Skarn {tag} has been verified and staged. Restart to apply it."
                )),
            )),
            UpdateStatus::ManualInstall { path, command, .. } => Some((
                CalloutTone::Info,
                "Verified update downloaded".to_string(),
                Some(format!("Verified at {}. Run: {command}", path.display())),
            )),
            UpdateStatus::BlockedLocalOnly => Some((
                CalloutTone::Warn,
                "Blocked by Local-only privacy mode".to_string(),
                Some("Zero outbound update checks occur while Local-only mode is enabled.".into()),
            )),
            UpdateStatus::Disabled(msg) => Some((
                CalloutTone::Info,
                UPDATES_PAUSED_TITLE.to_string(),
                Some(msg.clone()),
            )),
            UpdateStatus::Failed(msg) => Some((
                CalloutTone::Error,
                "Update error".to_string(),
                Some(msg.clone()),
            )),
            UpdateStatus::FailedWithReleaseUrl { message, .. } => Some((
                CalloutTone::Error,
                "Update error".to_string(),
                Some(message.clone()),
            )),
        };

        let installable_release = match &status {
            UpdateStatus::UpdateAvailable(info) if info.newer && info.installer_available => {
                Some(info.latest_tag.clone())
            }
            _ => None,
        };
        let restart_ready = matches!(&status, UpdateStatus::RestartRequired { .. });
        let copy_manual_cmd = match &status {
            UpdateStatus::ManualInstall { command, .. } => Some(command.clone()),
            _ => None,
        };
        let fallback_release_url = match &status {
            UpdateStatus::FailedWithReleaseUrl { release_url, .. }
            | UpdateStatus::ManualInstall { release_url, .. } => Some(release_url.clone()),
            UpdateStatus::UpdateAvailable(info) if !info.installer_available => {
                Some(info.release_url.clone())
            }
            _ => None,
        };
        let downloading_progress = match &status {
            UpdateStatus::Downloading { downloaded, total } => Some((*downloaded, *total)),
            _ => None,
        };
        let available_release_notes = match &status {
            UpdateStatus::UpdateAvailable(info) => Some((
                info.latest_tag.clone(),
                info.release_notes.clone().unwrap_or_else(|| {
                    "No release notes provided for this release. Open GitHub Releases for details."
                        .to_string()
                }),
            )),
            _ => None,
        };
        let current_highlights = self.highlights_expanded.then(current_version_highlights);

        let version_card = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_SM))
            .bg(t.elevated)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(SPACE_3))
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("CURRENT VERSION"),
                    )
                    .child(
                        mono_label(TYPE_BODY, t.ink_bright)
                            .w_full()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("v{CURRENT_VERSION}")),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .child(REPOSITORY_URL),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .max_w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(SPACE_2))
                    .when(restart_ready, |row| {
                        row.child(
                            StudioButton::new(
                                "settings-restart-update-btn",
                                "Restart to finish update",
                                t,
                                ButtonVariant::Accent,
                                Some(StudioIcon::Refresh),
                                false,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let spawn_res = std::env::current_exe().and_then(|exe| {
                                    std::process::Command::new(exe)
                                        .stdin(std::process::Stdio::null())
                                        .stdout(std::process::Stdio::null())
                                        .stderr(std::process::Stdio::null())
                                        .spawn()
                                });
                                match spawn_res {
                                    Ok(_) => cx.quit(),
                                    Err(err) => {
                                        this.bridge.update(cx, |b, cx| {
                                            b.push_toast(
                                                crate::toasts::ToastTone::Error,
                                                "Restart failed",
                                                Some(format!(
                                                    "Could not relaunch Skarn automatically: {err}"
                                                )),
                                                Some(crate::sound::SoundCue::Error),
                                                cx,
                                            );
                                        });
                                    }
                                }
                            })),
                        )
                    })
                    .when_some(copy_manual_cmd, |row, cmd| {
                        row.child(
                            StudioButton::new(
                                "settings-copy-update-cmd-btn",
                                "Copy install command",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Copy),
                                false,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        cmd.clone(),
                                    ));
                                    this.bridge.update(cx, |b, cx| {
                                        b.push_toast(
                                            crate::toasts::ToastTone::Ok,
                                            "Install command copied",
                                            None,
                                            None,
                                            cx,
                                        );
                                    });
                                },
                            )),
                        )
                    })
                    .when_some(fallback_release_url, |row, url| {
                        row.child(
                            StudioButton::new(
                                "settings-open-release-url-btn",
                                "Open Release Page",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Globe),
                                false,
                            )
                            .on_click(move |_, _, _| {
                                crate::ui::context_menu::open_url_externally(&url);
                            }),
                        )
                    })
                    .when_some(installable_release, |row, tag| {
                        row.child(
                            StudioButton::new(
                                "settings-download-install-btn",
                                format!("Download & Install {tag}"),
                                t,
                                ButtonVariant::Accent,
                                Some(StudioIcon::Refresh),
                                local_only || is_busy,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    b.download_and_install_update(cx);
                                });
                            })),
                        )
                    })
                    .child(
                        StudioButton::new(
                            "settings-check-updates-btn",
                            if matches!(status, UpdateStatus::Checking) {
                                "Checking…"
                            } else {
                                "Check for updates"
                            },
                            t,
                            ButtonVariant::Hairline,
                            Some(StudioIcon::Refresh),
                            local_only || is_busy,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                b.check_for_updates(cx);
                            });
                        })),
                    ),
            );
        #[cfg(test)]
        let version_card = version_card.child(probe_card(
            self.bounds_capture.clone(),
            "updates.version_card",
        ));

        let auto_update_card = StudioToggleRow::render(
            t,
            StudioIcon::Shield,
            if auto_check && !local_only {
                t.pyrite
            } else {
                t.ink_muted
            },
            if auto_check && !local_only {
                t.pyrite
            } else {
                t.grid_minor
            },
            "Check automatically on startup",
            UPDATES_AUTO_CHECK_DESC,
            StudioButton::new(
                "settings-auto-update-toggle",
                if auto_check && local_only {
                    "Paused (Local-only)"
                } else if auto_check {
                    "Enabled"
                } else {
                    "Off"
                },
                t,
                if auto_check && !local_only {
                    ButtonVariant::Accent
                } else {
                    ButtonVariant::Hairline
                },
                None,
                false,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bridge.update(cx, |b, cx| {
                    b.set_check_updates_on_startup(!auto_check, cx);
                });
            }))
            .into_any_element(),
        );
        #[cfg(test)]
        let auto_update_card = auto_update_card.child(probe_card(
            self.bounds_capture.clone(),
            "updates.auto_update_card",
        ));

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_4))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_HEADING))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child("Updates"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .child(UPDATES_SUBTITLE),
                    ),
            )
            // Current version card
            .child(version_card)
            // Status callout
            .when_some(status_callout, |col, (tone, title, detail)| {
                let callout =
                    StudioCallout::render(t, tone, title, detail.map(SharedString::from), None)
                        .font_features(tabular_nums());
                #[cfg(test)]
                let callout = callout.child(probe_card(
                    self.bounds_capture.clone(),
                    "updates.status_callout",
                ));
                col.child(callout)
            })
            .when_some(downloading_progress, |col, (downloaded, total)| {
                let pct = if total > 0 {
                    (downloaded as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                col.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .w_full()
                                .h(px(4.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(t.well)
                                .overflow_hidden()
                                .child(div().w(gpui::relative(pct)).h_full().bg(t.info)),
                        )
                        .child(mono_metric(TYPE_META, t.ink_muted).child(if total > 0 {
                            format!("{:.0}% · {downloaded} / {total} bytes", pct * 100.0)
                        } else {
                            format!("{downloaded} bytes")
                        })),
                )
            })
            .when_some(available_release_notes, |col, (tag, notes)| {
                col.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.ink_muted)
                                .child(format!("WHAT'S NEW IN {tag}")),
                        )
                        .child(Self::render_release_notes_box(
                            "settings-update-whats-new",
                            &notes,
                            180.0,
                            t,
                        )),
                )
            })
            // Automatic startup check toggle
            .child(auto_update_card)
            // Collapsible current-version highlights
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .id("settings-current-highlights-toggle")
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(t.surface)
                            .border_1()
                            .border_color(t.grid_minor)
                            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.highlights_expanded = !this.highlights_expanded;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_primary)
                                    .child(format!(
                                        "Current version (v{CURRENT_VERSION}) highlights"
                                    )),
                            )
                            .child(icon(
                                if self.highlights_expanded {
                                    StudioIcon::ChevronDown
                                } else {
                                    StudioIcon::ChevronRight
                                },
                                ICON_SM,
                                t.ink_muted,
                            )),
                    )
                    .when_some(current_highlights, |sec, notes| {
                        sec.child(Self::render_release_notes_box(
                            "settings-current-highlights-body",
                            &notes,
                            200.0,
                            t,
                        ))
                    }),
            )
            // Coding Plane CLIs (PR #35 updater controls)
            .child(div().w_full().h(px(1.0)).flex_shrink_0().bg(t.grid_minor))
            .child(self.render_cli_updates_section(t, local_only, cx))
    }
}

impl Render for SettingsModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::SettingsModal);
        #[cfg(test)]
        {
            let mut cap = self.bounds_capture.borrow_mut();
            cap.cards.clear();
            cap.labels.clear();
        }
        let (t, active_tab) = self
            .bridge
            .read_with(cx, |b, _| (b.theme(), b.settings_tab));
        let bridge_for_backdrop = self.bridge.clone();

        let scroll_id = match active_tab {
            SettingsTab::Providers => "settings-providers-scroll",
            SettingsTab::Workspace => "settings-workspace-scroll",
            SettingsTab::Appearance => "settings-appearance-scroll",
            SettingsTab::Updates => "settings-updates-pane",
        };
        let tab_content = match active_tab {
            SettingsTab::Providers => self.render_providers_tab(t, cx).into_any_element(),
            SettingsTab::Workspace => self.render_workspace_tab(t, cx).into_any_element(),
            SettingsTab::Appearance => self.render_appearance_tab(t, cx).into_any_element(),
            SettingsTab::Updates => self.render_updates_tab(t, cx).into_any_element(),
        };

        let content_viewport = div()
            .id(scroll_id)
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .overflow_y_scroll()
            .overflow_x_hidden()
            .track_scroll(&self.content_scroll)
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .p(px(SPACE_5))
            .child(tab_content);
        #[cfg(test)]
        let content_viewport = content_viewport
            .child(probe_slot(self.bounds_capture.clone(), |cap, b| {
                cap.content_viewport = Some(b)
            }));

        let tab_rail = div()
            .id("settings-tab-rail")
            .relative()
            .w(px(200.0))
            .h_full()
            .flex_shrink_0()
            .min_h_0()
            .overflow_y_scroll()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .bg(t.surface)
            .border_r_1()
            .border_color(t.grid_major)
            .p(px(SPACE_3))
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .child(self.render_tab_btn(
                SettingsTab::Providers,
                active_tab,
                "Providers",
                StudioIcon::Spark,
                t,
                cx,
            ))
            .child(self.render_tab_btn(
                SettingsTab::Workspace,
                active_tab,
                "Workspace",
                StudioIcon::Folder,
                t,
                cx,
            ))
            .child(self.render_tab_btn(
                SettingsTab::Appearance,
                active_tab,
                "Appearance",
                StudioIcon::Settings,
                t,
                cx,
            ))
            .child(self.render_tab_btn(
                SettingsTab::Updates,
                active_tab,
                "Updates",
                StudioIcon::Refresh,
                t,
                cx,
            ));
        #[cfg(test)]
        let tab_rail = tab_rail.child(probe_slot(self.bounds_capture.clone(), |cap, b| {
            cap.tab_rail = Some(b)
        }));

        let body = div()
            .relative()
            .w_full()
            .h_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            // Modal header
            .child(
                div()
                    .h(px(46.0))
                    .flex_shrink_0()
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_4))
                    .bg(t.surface)
                    .border_b_1()
                    .border_color(t.grid_major)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(StudioIcon::Settings, ICON_MD, t.pyrite))
                            .child(
                                div()
                                    .text_size(px(TYPE_BODY))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child("Settings"),
                            )
                            .child(StudioKeycap::render(t, "Ctrl+,")),
                    )
                    .child(
                        StudioButton::icon_only(
                            "settings-close-btn",
                            t,
                            StudioIcon::Close,
                            28.0,
                            t.ink_secondary,
                            t.err_well,
                        )
                        .tooltip(studio_tooltip(t, "Close settings (Esc)"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.close_settings(cx));
                        })),
                    ),
            )
            // Split rail + content pane
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .bg(t.ground)
                    .child(tab_rail)
                    .child(content_viewport),
            );
        #[cfg(test)]
        let body = body.child(probe_slot(self.bounds_capture.clone(), |cap, b| {
            cap.modal_body = Some(b)
        }));
        let body = body.into_any_element();

        let vp = window.viewport_size();
        let modal_w = (f32::from(vp.width) - 64.0).clamp(320.0, 900.0);
        let modal_h = (f32::from(vp.height) - 64.0).clamp(300.0, 720.0);

        StudioModal::render(
            "settings-modal-overlay",
            t,
            modal_w,
            modal_h,
            body,
            move |_, _, cx| {
                bridge_for_backdrop.update(cx, |b, cx| b.close_settings(cx));
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::UpdateCheckResult;
    use skarn_ai::updates::ReleaseAsset;
    use skarn_protocol::PlaneUpdateInfoDto;

    #[gpui::test]
    async fn settings_updates_tab_renders_and_respects_local_only_and_prefs(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let prefs_path = dir.path().join("gpui-preferences.json");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));

        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| SettingsModalView::new(b, cx))
                })
            })
            .await
            .expect("open settings modal test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut vcx).expect("settings modal root");
        let bridge = view.read_with(&vcx, |v, _| v.bridge.clone());

        // Switch to Updates tab and verify default disabled state renders cleanly.
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Updates, cx);
            assert!(b.check_updates_on_startup);
        });
        vcx.run_until_parked();

        // Toggle startup auto-check off and verify persistence in gpui-preferences.json.
        bridge.update(&mut vcx, |b, cx| {
            b.set_check_updates_on_startup(false, cx);
            assert!(!b.check_updates_on_startup);
        });
        let prefs_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).expect("gpui-preferences.json"))
                .expect("valid json");
        assert_eq!(prefs_json["checkUpdatesOnStartup"], false);

        // Verify local_only immediately blocks check_for_updates and updates UI state.
        bridge.update(&mut vcx, |b, cx| {
            b.set_local_only(true, cx);
            b.check_for_updates(cx);
            assert_eq!(b.update_status, UpdateStatus::BlockedLocalOnly);
        });
        vcx.run_until_parked();

        // Verify UpdateAvailable state renders cleanly (including Download & Install CTA path).
        bridge.update(&mut vcx, |b, cx| {
            b.set_local_only(false, cx);
            b.update_status = UpdateStatus::UpdateAvailable(UpdateCheckResult {
                current_version: "0.2.0".into(),
                latest_tag: "v0.2.1".into(),
                newer: true,
                release_url: format!("{REPOSITORY_URL}/releases/tag/v0.2.1"),
                installer_available: true,
                installer: Some(ReleaseAsset {
                    name: "Skarn-Setup-0.2.1.exe".into(),
                    download_url: "https://example.invalid/Skarn-Setup-0.2.1.exe".into(),
                    size: 1024,
                }),
                checksum: None,
                checksums_manifest: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt".into(),
                    size: 128,
                }),
                checksums_signature: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt.minisig".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt.minisig".into(),
                    size: 256,
                }),
                release_notes: Some("• Faster thumbnails\n• Release notes in Settings".into()),
            });
            cx.notify();
        });
        vcx.run_until_parked();
    }

    fn assert_no_overflow(
        label: &str,
        viewport_w: f32,
        viewport_h: f32,
        check_vertical_fit: bool,
        cap: &SettingsBoundsCapture,
        rows: &[crate::ui::primitives::RowBoundsSnapshot],
    ) {
        let eps = 0.5;
        let modal = cap.modal_body.expect("modal_body bounds");
        let rail = cap.tab_rail.expect("tab_rail bounds");
        let content = cap.content_viewport.expect("content_viewport bounds");

        assert!(
            f32::from(modal.left()) >= -eps
                && f32::from(modal.right()) <= viewport_w + eps
                && f32::from(modal.top()) >= -eps
                && f32::from(modal.bottom()) <= viewport_h + eps,
            "[{label}] modal_body {modal:?} escaped window {viewport_w}x{viewport_h}"
        );
        assert!(
            f32::from(rail.left()) >= f32::from(modal.left()) - eps
                && f32::from(rail.right()) <= f32::from(content.left()) + eps
                && f32::from(rail.top()) >= f32::from(modal.top()) - eps
                && f32::from(rail.bottom()) <= f32::from(modal.bottom()) + eps,
            "[{label}] tab_rail {rail:?} overflowed modal {modal:?} or overlapped content {content:?}"
        );
        assert!(
            f32::from(content.right()) <= f32::from(modal.right()) + eps
                && f32::from(content.top()) >= f32::from(modal.top()) - eps
                && f32::from(content.bottom()) <= f32::from(modal.bottom()) + eps,
            "[{label}] content_viewport {content:?} overflowed modal_body {modal:?}"
        );

        assert!(
            !cap.cards.is_empty(),
            "[{label}] expected probed cards to be non-empty"
        );
        for (name, b) in &cap.cards {
            assert!(
                f32::from(b.left()) >= f32::from(content.left()) - eps,
                "[{label}] card `{name}` {b:?} overflowed left of content_viewport {content:?}"
            );
            assert!(
                f32::from(b.right()) <= f32::from(content.right()) - 12.0 + eps,
                "[{label}] card `{name}` {b:?} overflowed right padding / scrollbar gutter of content_viewport {content:?}"
            );
            assert!(
                f32::from(b.right()) <= f32::from(modal.right()) + eps,
                "[{label}] card `{name}` {b:?} overflowed modal_body right edge {modal:?}"
            );
            if check_vertical_fit {
                assert!(
                    f32::from(b.bottom()) <= f32::from(content.bottom()) + eps,
                    "[{label}] card `{name}` {b:?} overflowed bottom of content_viewport {content:?}"
                );
                assert!(
                    f32::from(b.bottom()) <= f32::from(modal.bottom()) + eps,
                    "[{label}] card `{name}` {b:?} overflowed bottom of modal_body {modal:?}"
                );
            }
        }

        for row in rows {
            let card = row
                .card
                .unwrap_or_else(|| panic!("[{label}] row `{}` missing card bounds", row.label));
            let text_col = row
                .text_col
                .unwrap_or_else(|| panic!("[{label}] row `{}` missing text_col bounds", row.label));

            assert!(
                f32::from(card.left()) >= f32::from(content.left()) - eps
                    && f32::from(card.right()) <= f32::from(content.right()) - 12.0 + eps,
                "[{label}] row `{}` card {card:?} escaped content_viewport {content:?}",
                row.label
            );
            assert!(
                f32::from(text_col.left()) >= f32::from(card.left()) - eps
                    && f32::from(text_col.right()) <= f32::from(card.right()) - 10.0 + eps,
                "[{label}] row `{}` text_col {text_col:?} clipped against card {card:?}",
                row.label
            );
            assert!(
                f32::from(text_col.top()) >= f32::from(card.top()) - eps
                    && f32::from(text_col.bottom()) <= f32::from(card.bottom()) + eps,
                "[{label}] row `{}` text_col {text_col:?} clipped vertically inside card {card:?}",
                row.label
            );
            if let Some(action) = row.action {
                let horiz_clear = f32::from(text_col.right()) <= f32::from(action.left()) + eps;
                let vert_clear = f32::from(text_col.bottom()) <= f32::from(action.top()) + eps;
                assert!(
                    horiz_clear || vert_clear,
                    "[{label}] row `{}` text_col {text_col:?} overlapped action {action:?}",
                    row.label
                );
                assert!(
                    f32::from(action.right()) <= f32::from(card.right()) + eps
                        && f32::from(action.bottom()) <= f32::from(card.bottom()) + eps,
                    "[{label}] row `{}` action {action:?} overflowed card {card:?}",
                    row.label
                );
            }
        }
    }

    async fn run_bounds_sweep_for_size(
        cx: &mut gpui::TestAppContext,
        width: f32,
        height: f32,
        expect_updates_fit_vertically: bool,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(width), px(height)),
        };

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, _| {
                            b.provider_feedback = Some(Err(
                                "Endpoint timed out while validating API key against https://very-long-gateway.example.invalid/v1/models with extended diagnostic context."
                                    .to_string(),
                            ));
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "moonshotai/kimi-k3.1-pro-ultra-long-context-preview".into(),
                                display_name:
                                    "moonshotai/kimi-k3.1-pro-ultra-long-context-preview".into(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status:
                                    skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(128_000),
                                reasoning_capability:
                                    skarn_protocol::ReasoningCapabilityDto::default(),
                                supports_vision: false,
                            });
                            b.selected_model_id =
                                Some("moonshotai/kimi-k3.1-pro-ultra-long-context-preview".into());
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings bounds window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut vcx).expect("settings root");
        let bridge = view.read_with(&vcx, |v, _| v.bridge.clone());

        // 1. Providers tab
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Providers, cx);
            b.provider_feedback = Some(Err(
                "Endpoint timed out while validating API key against https://very-long-gateway.example.invalid/v1/models with extended diagnostic context."
                    .to_string(),
            ));
            cx.notify();
        });
        crate::ui::primitives::begin_row_bounds_capture();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let rows = crate::ui::primitives::take_row_bounds_capture();
        let cap = view.read_with(&vcx, |v, _| v.bounds_capture.borrow().clone());
        assert_no_overflow(
            &format!("{width}x{height}/providers"),
            width,
            height,
            false,
            &cap,
            &rows,
        );
        assert!(
            rows.iter().any(|r| r.label.contains("Connection failed")),
            "expected provider error callout to be measured"
        );

        // 2. Appearance tab across all 3 mineral themes
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Appearance, cx);
        });
        for variant in ThemeVariant::ALL {
            bridge.update(&mut vcx, |b, cx| b.set_theme(variant, cx));
            crate::ui::primitives::begin_row_bounds_capture();
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
            let rows = crate::ui::primitives::take_row_bounds_capture();
            let cap = view.read_with(&vcx, |v, _| v.bounds_capture.borrow().clone());
            assert_no_overflow(
                &format!("{width}x{height}/appearance/{}", variant.settings_key()),
                width,
                height,
                false,
                &cap,
                &rows,
            );
            assert!(
                rows.len() >= 2,
                "expected both appearance toggle rows to be measured"
            );
        }

        // 3. Updates tab (Disabled state)
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Updates, cx);
            b.update_status =
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into());
            cx.notify();
        });
        crate::ui::primitives::begin_row_bounds_capture();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let rows = crate::ui::primitives::take_row_bounds_capture();
        let cap = view.read_with(&vcx, |v, _| v.bounds_capture.borrow().clone());
        assert_no_overflow(
            &format!("{width}x{height}/updates/disabled"),
            width,
            height,
            expect_updates_fit_vertically,
            &cap,
            &rows,
        );
        assert!(
            rows.iter().any(|r| r.label.contains(UPDATES_PAUSED_TITLE))
                && rows
                    .iter()
                    .any(|r| r.label.contains("Check automatically on startup")),
            "expected both updates callout and auto-check toggle row to be measured"
        );

        // 4. Updates tab (UpdateAvailable with both action buttons)
        bridge.update(&mut vcx, |b, cx| {
            b.update_status = UpdateStatus::UpdateAvailable(UpdateCheckResult {
                current_version: "0.2.0".into(),
                latest_tag: "v0.2.1".into(),
                newer: true,
                release_url: format!("{REPOSITORY_URL}/releases/tag/v0.2.1"),
                installer_available: true,
                installer: Some(ReleaseAsset {
                    name: "Skarn-Setup-0.2.1.exe".into(),
                    download_url: "https://example.invalid/Skarn-Setup-0.2.1.exe".into(),
                    size: 1024,
                }),
                checksum: None,
                checksums_manifest: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt".into(),
                    size: 128,
                }),
                checksums_signature: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt.minisig".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt.minisig".into(),
                    size: 256,
                }),
                release_notes: Some("• Faster thumbnails\n• Release notes in Settings".into()),
            });
            cx.notify();
        });
        crate::ui::primitives::begin_row_bounds_capture();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let rows = crate::ui::primitives::take_row_bounds_capture();
        let cap = view.read_with(&vcx, |v, _| v.bounds_capture.borrow().clone());
        assert_no_overflow(
            &format!("{width}x{height}/updates/available"),
            width,
            height,
            expect_updates_fit_vertically,
            &cap,
            &rows,
        );
    }

    #[gpui::test]
    async fn settings_modal_all_tabs_zero_overflow_compact_and_standard(
        cx: &mut gpui::TestAppContext,
    ) {
        // Updates now hosts both Skarn Desktop App and Coding Plane CLIs (scrollable in StudioModal viewport).
        run_bounds_sweep_for_size(cx, 900.0, 620.0, false).await;
        run_bounds_sweep_for_size(cx, 1280.0, 800.0, false).await;
        run_bounds_sweep_for_size(cx, 640.0, 460.0, false).await;
    }

    #[test]
    fn settings_providers_have_unique_ids_and_zero_internal_jargon() {
        let mut ids = std::collections::HashSet::new();
        let mut labels = std::collections::HashSet::new();
        for preset in PROVIDER_PRESETS {
            assert!(
                ids.insert(preset.id),
                "duplicate provider preset id: {}",
                preset.id
            );
            assert!(
                labels.insert(preset.label),
                "duplicate provider preset label: {}",
                preset.label
            );
        }

        let copy_corpus = [
            SETTINGS_PROVIDERS_KEY_NOTE,
            SETTINGS_CODING_PLANES_NOTE,
            SETTINGS_CLI_UPDATES_NOTE,
            UPDATES_CHECKING_DETAIL,
            UPDATES_PAUSED_TITLE,
            UPDATES_SUBTITLE,
            UPDATES_AUTO_CHECK_DESC,
            crate::updates::UPDATES_DISABLED_MESSAGE,
            crate::live_browser::LIVE_BROWSER_EMPTY_TITLE,
            crate::live_browser::LIVE_BROWSER_EMPTY_DESC,
            crate::editor_window::EDITOR_EMPTY_SUBTITLE,
        ];
        let banned = [
            "GPUI",
            "viewport/input",
            "release channel not configured",
            "non-blocking",
            "in the browser",
            "WebView2",
            "lazy child",
            "0 / 0k",
            "No subagents yet",
        ];
        for text in copy_corpus {
            let lower = text.to_ascii_lowercase();
            for term in banned {
                assert!(
                    !lower.contains(&term.to_ascii_lowercase()),
                    "banned internal jargon `{term}` leaked in user-visible copy: {text:?}"
                );
            }
        }
        assert!(
            !copy_corpus.is_empty(),
            "copy corpus guard must stay non-empty"
        );
    }

    #[gpui::test]
    async fn settings_modal_clears_stale_provider_feedback_on_edit(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(Default::default(), move |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    *bridge_sink.borrow_mut() = Some(bridge.clone());
                    cx.new(|cx| SettingsModalView::new(bridge, cx))
                })
            })
            .await
            .expect("open settings modal window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");

        // Preset selection clears stale feedback.
        bridge.update(&mut vcx, |b, cx| {
            b.provider_feedback = Some(Err("stale failure".into()));
            cx.notify();
        });
        vcx.update(|_, cx| {
            modal.update(cx, |m, cx| m.apply_preset(&PROVIDER_PRESETS[0], cx));
        });
        assert!(bridge.read_with(&vcx, |b, _| b.provider_feedback.is_none()));

        // Direct text edits on base URL input clear stale feedback.
        bridge.update(&mut vcx, |b, cx| {
            b.provider_feedback = Some(Err("stale url failure".into()));
            cx.notify();
        });
        vcx.update(|window, cx| {
            let input = modal.read(cx).base_url_input.clone();
            input.update(cx, |inp, cx| {
                gpui::EntityInputHandler::replace_text_in_range(inp, None, "/custom", window, cx);
            });
        });
        assert!(bridge.read_with(&vcx, |b, _| b.provider_feedback.is_none()));
    }

    #[gpui::test]
    async fn settings_providers_shows_all_coding_planes_and_updates_settles_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(640.0), px(520.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings_for_plane(PlaneId::antigravity_acp(), cx);
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        for expected in [
            "providers.coding_planes_section",
            "providers.plane.antigravity",
            "providers.plane.claude_agent",
            "providers.plane.codex",
            "providers.plane.gemini_cli",
            "providers.status_card",
            "providers.presets_section",
        ] {
            assert!(
                cap.cards.iter().any(|(name, _)| name == expected),
                "missing expected settings card `{expected}`"
            );
        }
        assert!(modal.read_with(&vcx, |m, _| {
            m.is_plane_expanded(&PlaneId::antigravity_acp())
        }));

        // Switch to Updates tab and verify Coding Plane CLIs section + 0 idle animations at rest.
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Updates, cx);
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let upd_cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        for expected in [
            "updates.version_card",
            "updates.cli_section",
            "updates.cli.antigravity",
            "updates.cli.claude_agent",
            "updates.cli.codex",
            "updates.cli.gemini_cli",
        ] {
            assert!(
                upd_cap.cards.iter().any(|(name, _)| name == expected),
                "missing expected updates card `{expected}`"
            );
        }
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Coding Plane CLIs section must keep 0 idle animations at rest"
        );
    }

    #[gpui::test]
    async fn settings_providers_install_location_bar_states_and_zero_idle_at_narrow_width(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(520.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open narrow settings window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        // Set a custom install root and verify it persists and renders inside the Install Location bar.
        let custom_root = dir.path().join("skarn-tools");
        let custom_root_str = skarn_fs::display_path(&custom_root);
        bridge.update(&mut vcx, |b, cx| {
            b.save_plane_install_root(Some(custom_root_str.clone()), cx)
                .expect("save custom install root");
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_install_root().map(str::to_owned)),
            Some(custom_root_str)
        );

        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert!(
            cap.cards
                .iter()
                .any(|(name, _)| name == "providers.install_location_bar"),
            "missing Install Location bar probe card"
        );
        for (name, b) in &cap.cards {
            if name.starts_with("providers.") {
                assert!(
                    b.size.width > px(0.0),
                    "expected positive width for {name} at narrow viewport"
                );
            }
        }

        // Exercise Failed install state and ensure 0 idle animations at rest.
        let mut installs = BTreeMap::new();
        installs.insert(
            PlaneId::codex_app_server(),
            PlaneInstallState::Failed {
                error: "Node.js / npm is required to install Codex.".into(),
                output_snippet: Some("npm: command not found".into()),
            },
        );
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_installs_for_test(installs, cx);
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Coding Planes Install states must keep 0 idle animations at rest"
        );

        // Reset back to default install root.
        bridge.update(&mut vcx, |b, cx| {
            b.save_plane_install_root(None, cx)
                .expect("reset install root");
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_install_root().map(str::to_owned)),
            None
        );
    }

    #[gpui::test]
    async fn settings_ready_plane_exposes_reauth_and_refresh_and_modal_expands_on_desktop(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let fake_agy_path =
            skarn_fs::display_path(
                &dir.path()
                    .join(if cfg!(windows) { "agy.exe" } else { "agy" }),
            );
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(1280.0), px(800.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                            b.set_cached_planes_for_test(
                                vec![
                                    PlaneDescriptor::native_skarn(),
                                    PlaneDescriptor {
                                        id: PlaneId::antigravity_acp(),
                                        kind: PlaneKind::AntigravityAcp,
                                        display_name: "Antigravity".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: true,
                                        resolved_path: Some(fake_agy_path),
                                        auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                                        models: vec![skarn_protocol::PlaneModelOptionDto {
                                            id: "gemini-4-hydrogen-high".into(),
                                            display_name: "Gemini 4 Hydrogen".into(),
                                            description: None,
                                            base_id: Some("gemini-4-hydrogen".into()),
                                            effort: Some("high".into()),
                                            supported_efforts: Vec::new(),
                                            default_effort: None,
                                        }],
                                        account_label: Some(
                                            "alice@example.com (Google OAuth)".into(),
                                        ),
                                        slash_commands: Vec::new(),
                                    },
                                ],
                                cx,
                            );
                        });
                        cx.new(|cx| {
                            let mut view = SettingsModalView::new(b, cx);
                            view.expanded_planes.insert(PlaneId::antigravity_acp());
                            view
                        })
                    },
                )
            })
            .await
            .expect("open desktop settings window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        let body = cap.modal_body.expect("modal_body bounds");
        assert!(
            f32::from(body.size.width) >= 890.0 && f32::from(body.size.width) <= 901.0,
            "expected generous ~900px desktop Settings width, got {:?}",
            body.size.width
        );
        assert!(
            f32::from(body.size.height) >= 710.0 && f32::from(body.size.height) <= 721.0,
            "expected generous ~720px desktop Settings height, got {:?}",
            body.size.height
        );

        let reauth_btn = vcx
            .debug_bounds("settings-plane-reauth-antigravity_acp")
            .expect("expanded Ready Antigravity card must expose Switch account");
        let refresh_btn = vcx
            .debug_bounds("settings-plane-refresh-models-antigravity_acp")
            .expect("expanded Ready Antigravity card must expose Refresh models");
        let account_pill = vcx
            .debug_bounds("settings-plane-account-antigravity_acp")
            .expect("Ready Antigravity card must expose account_label");
        let isolated_note = vcx
            .debug_bounds("settings-plane-isolated-profile-note")
            .expect("Antigravity card must expose Isolated Skarn profile note");
        let uninstall_btn = vcx
            .debug_bounds("settings-plane-uninstall-antigravity_acp")
            .expect("installed plane must expose Uninstall button");
        assert!(f32::from(reauth_btn.size.width) > 0.0);
        assert!(f32::from(refresh_btn.size.width) > 0.0);
        assert!(f32::from(account_pill.size.width) > 0.0);
        assert!(f32::from(isolated_note.size.width) > 0.0);
        assert!(f32::from(uninstall_btn.size.width) > 0.0);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Ready expanded plane card must keep 0 idle animations at rest"
        );

        // Refreshing state activates spinner and status line, then settles cleanly back to 0 idle animations.
        let mut refreshing_map = BTreeMap::new();
        refreshing_map.insert(
            PlaneId::antigravity_acp(),
            PlaneUpdateInfoDto {
                plane_id: PlaneId::antigravity_acp(),
                installed_version: Some("1.6.4".into()),
                latest_version: Some("1.6.4".into()),
                state: PlaneUpdateState::UpToDate,
                can_self_update: true,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(60_000),
                auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                available_models: Vec::new(),
                account_label: Some("alice@example.com (Google OAuth)".into()),
                slash_commands: Vec::new(),
                models_refreshing: true,
                last_refresh_status: Some("Refreshing…".into()),
                login_flow: None,
            },
        );
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_some());
        assert!(bridge.read_with(&vcx, |b, _| {
            b.is_plane_models_refreshing(&PlaneId::antigravity_acp())
                && b.plane_refresh_status(&PlaneId::antigravity_acp()) == Some("Refreshing…")
        }));

        // Settling to timeout error keeps honest error feedback and 0 idle animations.
        let settled_timeout = refreshing_map.get_mut(&PlaneId::antigravity_acp()).unwrap();
        settled_timeout.models_refreshing = false;
        settled_timeout.last_refresh_status = Some("Model refresh timed out after 20s".into());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_some());
        assert!(bridge.read_with(&vcx, |b, _| {
            !b.is_plane_models_refreshing(&PlaneId::antigravity_acp())
                && b.plane_refresh_status(&PlaneId::antigravity_acp())
                    == Some("Model refresh timed out after 20s")
        }));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "timeout refresh status must return cleanly to 0 idle animations"
        );

        // Settling to Loaded 8 models on a silent background probe (no manual
        // refresh and no AuthRequired transition) must stay suppressed.
        let settled = refreshing_map.get_mut(&PlaneId::antigravity_acp()).unwrap();
        settled.models_refreshing = false;
        settled.last_refresh_status = Some("Loaded 8 models".into());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_none());
        assert!(bridge.read_with(&vcx, |b, _| {
            !b.is_plane_models_refreshing(&PlaneId::antigravity_acp())
                && b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .is_none()
        }));

        // Explicit manual refresh shows "Loaded 8 models" transiently, survives a
        // duplicate update event, obeys the generation guard, and auto-clears
        // after PLANE_REFRESH_SUCCESS_TTL with 0 idle animations.
        bridge.update(&mut vcx, |b, _| {
            b.mark_manual_model_refresh_for_test(PlaneId::antigravity_acp());
        });
        let settled_manual = refreshing_map.get_mut(&PlaneId::antigravity_acp()).unwrap();
        settled_manual.models_refreshing = false;
        settled_manual.last_refresh_status = Some("Loaded 8 models".into());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_some());
        assert!(bridge.read_with(&vcx, |b, _| {
            b.plane_refresh_status(&PlaneId::antigravity_acp()) == Some("Loaded 8 models")
        }));

        // Duplicate PlaneUpdatesChanged (e.g. version check completing) keeps it visible.
        vcx.background_executor
            .advance_clock(std::time::Duration::from_millis(1000));
        vcx.run_until_parked();
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| {
                b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .map(str::to_owned)
            }),
            Some("Loaded 8 models".into())
        );

        // Second manual refresh before the first timer expires replaces it with a new generation.
        vcx.background_executor
            .advance_clock(std::time::Duration::from_millis(1000));
        vcx.run_until_parked();
        bridge.update(&mut vcx, |b, _| {
            b.mark_manual_model_refresh_for_test(PlaneId::antigravity_acp());
        });
        refreshing_map
            .get_mut(&PlaneId::antigravity_acp())
            .unwrap()
            .last_refresh_status = Some("Loaded 9 models".into());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map, cx);
        });
        // Past the FIRST timer deadline (3.6s from first notice, 1.6s from second): still visible.
        vcx.background_executor
            .advance_clock(std::time::Duration::from_millis(1600));
        vcx.run_until_parked();
        assert_eq!(
            bridge.read_with(&vcx, |b, _| {
                b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .map(str::to_owned)
            }),
            Some("Loaded 9 models".into())
        );
        // Past the SECOND timer deadline: auto-cleared cleanly with 0 idle animations.
        vcx.background_executor
            .advance_clock(crate::runtime_bridge::PLANE_REFRESH_SUCCESS_TTL);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_none());
        assert!(bridge.read_with(&vcx, |b, _| {
            !b.is_plane_models_refreshing(&PlaneId::antigravity_acp())
                && b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .is_none()
        }));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "settled refresh status must return cleanly to 0 idle animations"
        );

        // Clicking Uninstall opens inline confirmation strip showing the exact target.
        let preview = bridge
            .read_with(&vcx, |b, _| {
                b.preview_plane_uninstall(&PlaneId::antigravity_acp())
            })
            .expect("preview uninstall");
        assert!(preview.contains(if cfg!(windows) { "agy.exe" } else { "agy" }));
        modal.update(&mut vcx, |m, cx| {
            m.confirm_uninstall_targets
                .insert(PlaneId::antigravity_acp(), Ok(preview));
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let strip = vcx
            .debug_bounds("settings-plane-uninstall-confirm-strip-antigravity_acp")
            .expect("inline Uninstall confirmation strip must render");
        assert!(f32::from(strip.size.width) > 0.0);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "inline Uninstall confirmation strip must keep 0 idle animations"
        );
    }

    #[gpui::test]
    async fn settings_antigravity_inline_login_states_dedup_clear_and_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let fake_agy_path =
            skarn_fs::display_path(
                &dir.path()
                    .join(if cfg!(windows) { "agy.exe" } else { "agy" }),
            );
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(960.0), px(720.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                            b.set_cached_planes_for_test(
                                vec![
                                    PlaneDescriptor::native_skarn(),
                                    PlaneDescriptor {
                                        id: PlaneId::antigravity_acp(),
                                        kind: PlaneKind::AntigravityAcp,
                                        display_name: "Antigravity".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: true,
                                        resolved_path: Some(fake_agy_path),
                                        auth_state: skarn_protocol::PlaneAuthState::AuthRequired,
                                        models: Vec::new(),
                                        account_label: None,
                                        slash_commands: Vec::new(),
                                    },
                                ],
                                cx,
                            );
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings login flow window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        let make_updates = |login_flow: Option<PlaneLoginFlowState>| {
            let mut map = BTreeMap::new();
            map.insert(
                PlaneId::antigravity_acp(),
                PlaneUpdateInfoDto {
                    plane_id: PlaneId::antigravity_acp(),
                    installed_version: Some("1.6.4".into()),
                    latest_version: Some("1.6.4".into()),
                    state: PlaneUpdateState::UpToDate,
                    can_self_update: true,
                    manual_command: None,
                    message: None,
                    checked_at_epoch_secs: Some(60_000),
                    auth_state: skarn_protocol::PlaneAuthState::AuthRequired,
                    available_models: Vec::new(),
                    account_label: None,
                    slash_commands: Vec::new(),
                    models_refreshing: false,
                    last_refresh_status: Some("Sign-in required".into()),
                    login_flow,
                },
            );
            map
        };

        // 1. Idle: no strip, 0 active animations, no browser URLs opened.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(make_updates(Some(PlaneLoginFlowState::Idle)), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("settings-agy-login-strip").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
        assert!(bridge.read_with(&vcx, |b, _| b.login_url_open_history.is_empty()));

        // 2. Starting: auto-expands Antigravity card, shows Starting strip & Cancel, keeps modal open.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::Starting {
                    message: "Opening Google sign-in…".into(),
                })),
                cx,
            );
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| b.settings_open));
        assert!(modal.read_with(&vcx, |m, _| {
            m.is_plane_expanded(&PlaneId::antigravity_acp())
        }));
        assert!(vcx.debug_bounds("settings-agy-login-starting").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-cancel-btn").is_some());
        assert!(bridge.read_with(&vcx, |b, _| b.login_url_open_history.is_empty()));

        // 3. AwaitingCode: opens browser URL once, stays deduped across re-renders & empty rejection.
        let url1 = "https://accounts.google.com/o/oauth2/auth?state=test-state-1".to_owned();
        let url2 = "https://accounts.google.com/o/oauth2/auth?state=test-state-2".to_owned();
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::AwaitingCode {
                    auth_url: url1.clone(),
                    message: "Paste the authorization code or callback URL from your browser."
                        .into(),
                })),
                cx,
            );
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| b.settings_open));
        assert!(vcx.debug_bounds("settings-agy-login-awaiting").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-open-btn").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-input-wrap").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-connect-btn").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-cancel-btn").is_some());
        assert!(vcx
            .debug_bounds("settings-agy-login-validation-error")
            .is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "AwaitingCode must keep 0 idle animations"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.clone()),
            vec![url1.clone()]
        );

        // Re-render does not duplicate browser open.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.len()),
            1
        );

        // Runtime rejecting empty input (same auth_url, updated error message) shows inline error
        // without opening another browser tab.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::AwaitingCode {
                    auth_url: url1.clone(),
                    message: "Paste the authorization code or callback URL first.".into(),
                })),
                cx,
            );
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-agy-login-validation-error")
            .is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.len()),
            1
        );

        // New auth_url opens a new browser tab.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::AwaitingCode {
                    auth_url: url2.clone(),
                    message: "Paste the authorization code or callback URL from your browser."
                        .into(),
                })),
                cx,
            );
        });
        vcx.run_until_parked();
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.clone()),
            vec![url1.clone(), url2]
        );

        // Local empty submit sets inline validation error.
        modal.update(&mut vcx, |m, cx| {
            m.submit_antigravity_login_code(cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(modal.read_with(&vcx, |m, _| m.antigravity_login_validation_err.is_some()));
        assert!(vcx
            .debug_bounds("settings-agy-login-validation-error")
            .is_some());

        // Non-empty submit clears the input buffer immediately.
        modal.update(&mut vcx, |m, cx| {
            m.antigravity_login_code_input
                .update(cx, |inp, cx| inp.set_value("synthetic-code-123", cx));
            m.antigravity_login_code_empty = false;
            m.submit_antigravity_login_code(cx);
        });
        assert!(modal.read_with(&vcx, |m, cx| {
            m.antigravity_login_code_input.read(cx).value().is_empty()
                && m.antigravity_login_code_empty
        }));

        // 4. Verifying: shows spinner strip, disables input/buttons (no live input wrap).
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::Verifying {
                    message: "Completing sign-in & loading models…".into(),
                })),
                cx,
            );
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("settings-agy-login-verifying").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-input-wrap").is_none());

        // 5. Failed: error strip with Try again + Dismiss, 0 active animations, dedup reset.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::Failed {
                    message: "Sign-in expired.".into(),
                })),
                cx,
            );
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("settings-agy-login-failed").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-retry-btn").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-dismiss-btn").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Failed state must keep 0 idle animations"
        );
        assert!(bridge.read_with(&vcx, |b, _| b.opened_plane_login_urls.is_empty()));

        // Cancel clears input buffer and dedup map.
        modal.update(&mut vcx, |m, cx| {
            m.antigravity_login_code_input
                .update(cx, |inp, cx| inp.set_value("synthetic-draft-456", cx));
            m.antigravity_login_code_empty = false;
            m.cancel_antigravity_login(cx);
        });
        assert!(modal.read_with(&vcx, |m, cx| {
            m.antigravity_login_code_input.read(cx).value().is_empty()
                && m.antigravity_login_code_empty
        }));

        // Closing modal clears input buffer.
        modal.update(&mut vcx, |m, cx| {
            m.antigravity_login_code_input
                .update(cx, |inp, cx| inp.set_value("synthetic-draft-789", cx));
            m.antigravity_login_code_empty = false;
        });
        bridge.update(&mut vcx, |b, cx| {
            b.close_settings(cx);
        });
        vcx.run_until_parked();
        assert!(modal.read_with(&vcx, |m, cx| {
            m.antigravity_login_code_input.read(cx).value().is_empty()
                && m.antigravity_login_code_empty
        }));

        // After returning to Idle, reopening with url1 triggers a fresh browser open.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(make_updates(None), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("settings-agy-login-strip").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::AwaitingCode {
                    auth_url: url1.clone(),
                    message: "Paste the authorization code or callback URL from your browser."
                        .into(),
                })),
                cx,
            );
        });
        vcx.run_until_parked();
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.len()),
            3,
            "returning to Idle must reset auth_url dedup so a fresh login opens the browser again"
        );
    }

    fn captured_label<'a>(cap: &'a SettingsBoundsCapture, key: &str) -> Option<&'a str> {
        cap.labels
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[gpui::test]
    async fn settings_plane_auth_transition_renders_switch_account_in_both_header_and_drawer(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{
            CoreInstanceId, EventEnvelope, FrontendEvent, PlaneAuthState, PlaneModelOptionDto,
            PROTOCOL_VERSION,
        };
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let fake_agy_path =
            skarn_fs::display_path(
                &dir.path()
                    .join(if cfg!(windows) { "agy.exe" } else { "agy" }),
            );
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(960.0), px(720.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                            b.set_cached_planes_for_test(
                                vec![
                                    PlaneDescriptor::native_skarn(),
                                    PlaneDescriptor {
                                        id: PlaneId::antigravity_acp(),
                                        kind: PlaneKind::AntigravityAcp,
                                        display_name: "Antigravity".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: true,
                                        resolved_path: Some(fake_agy_path.clone()),
                                        auth_state: PlaneAuthState::AuthRequired,
                                        models: Vec::new(),
                                        account_label: None,
                                        slash_commands: Vec::new(),
                                    },
                                ],
                                cx,
                            );
                            let mut installs = BTreeMap::new();
                            installs.insert(
                                PlaneId::antigravity_acp(),
                                PlaneInstallState::Installed {
                                    resolved_path: fake_agy_path,
                                },
                            );
                            b.set_plane_installs_for_test(installs, cx);
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings auth transition window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        // Initially collapsed AuthRequired: amber "Sign-in required" + "Sign in" button.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert_eq!(
            captured_label(&cap, "settings-plane-badge-antigravity_acp"),
            Some("Sign-in required")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-login-antigravity_acp"),
            Some("Sign in")
        );
        assert!(captured_label(&cap, "settings-plane-account-antigravity_acp").is_none());

        // Emit real PlaneUpdatesChanged transitioning Antigravity to Authenticated.
        let mut updates = BTreeMap::new();
        updates.insert(
            PlaneId::antigravity_acp(),
            PlaneUpdateInfoDto {
                plane_id: PlaneId::antigravity_acp(),
                installed_version: Some("1.6.5".into()),
                latest_version: Some("1.6.5".into()),
                state: PlaneUpdateState::UpToDate,
                can_self_update: true,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(60_000),
                auth_state: PlaneAuthState::Authenticated,
                available_models: vec![PlaneModelOptionDto {
                    id: "gemini-4-helium-high".into(),
                    display_name: "Gemini 4 Helium".into(),
                    description: None,
                    base_id: Some("gemini-4-helium".into()),
                    effort: Some("high".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                }],
                account_label: Some("user@example.com (Google OAuth)".into()),
                slash_commands: Vec::new(),
                models_refreshing: false,
                last_refresh_status: Some("Loaded 1 models".into()),
                login_flow: Some(PlaneLoginFlowState::Idle),
            },
        );
        bridge.update(&mut vcx, |b, cx| {
            let changed = b.apply_runtime_events(
                vec![RuntimeEvent::Protocol {
                    envelope: EventEnvelope {
                        protocol_version: PROTOCOL_VERSION,
                        workspace_id: None,
                        core_instance_id: CoreInstanceId::new("core_settings_auth_test").unwrap(),
                        sequence: 1,
                        request_id: None,
                        session_id: None,
                        payload: FrontendEvent::PlaneUpdatesChanged { updates },
                    },
                }],
                cx,
            );
            if changed {
                cx.notify();
            }
        });

        // Collapsed card must now show "Ready", "Switch account", and muted account_label.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap_collapsed = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert_eq!(
            captured_label(&cap_collapsed, "settings-plane-badge-antigravity_acp"),
            Some("Ready")
        );
        assert_eq!(
            captured_label(&cap_collapsed, "settings-plane-login-antigravity_acp"),
            Some("Switch account")
        );
        assert_eq!(
            captured_label(&cap_collapsed, "settings-plane-account-antigravity_acp"),
            Some("user@example.com (Google OAuth)")
        );
        assert!(vcx
            .debug_bounds("settings-plane-login-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("settings-plane-account-antigravity_acp")
            .is_some());

        // Expanding ACCOUNT & MODELS must also render "Switch account" (never "Sign in" or "Sign in / Re-auth").
        modal.update(&mut vcx, |m, cx| {
            m.expanded_planes.insert(PlaneId::antigravity_acp());
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap_expanded = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert_eq!(
            captured_label(&cap_expanded, "settings-plane-login-antigravity_acp"),
            Some("Switch account")
        );
        assert_eq!(
            captured_label(&cap_expanded, "settings-plane-reauth-antigravity_acp"),
            Some("Switch account")
        );
        assert!(cap_expanded
            .labels
            .iter()
            .filter(|(k, _)| k.contains("antigravity_acp"))
            .all(|(_, v)| v != "Sign in" && v != "Sign in / Re-auth"));
        assert_eq!(
            captured_label(&cap_expanded, "settings-plane-account-antigravity_acp"),
            Some("user@example.com (Google OAuth)")
        );
        assert!(vcx
            .debug_bounds("settings-plane-reauth-antigravity_acp")
            .is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Authenticated plane card and drawer must keep 0 idle animations"
        );
        // Fresh AuthRequired -> Authenticated transition shows "Loaded 1 models" transiently
        // and auto-clears after PLANE_REFRESH_SUCCESS_TTL.
        assert_eq!(
            bridge.read_with(&vcx, |b, _| {
                b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .map(str::to_owned)
            }),
            Some("Loaded 1 models".into())
        );
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_some());
        vcx.background_executor
            .advance_clock(crate::runtime_bridge::PLANE_REFRESH_SUCCESS_TTL);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| {
            b.plane_refresh_status(&PlaneId::antigravity_acp())
                .is_none()
        }));
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_none());
    }

    #[gpui::test]
    async fn settings_plane_not_installed_and_auth_required_labels(cx: &mut gpui::TestAppContext) {
        use skarn_protocol::PlaneAuthState;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let fake_agy_path =
            skarn_fs::display_path(
                &dir.path()
                    .join(if cfg!(windows) { "agy.exe" } else { "agy" }),
            );
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(960.0), px(720.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                            b.set_cached_planes_for_test(
                                vec![
                                    PlaneDescriptor::native_skarn(),
                                    PlaneDescriptor {
                                        id: PlaneId::codex_app_server(),
                                        kind: PlaneKind::CodexAppServer,
                                        display_name: "Codex".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: false,
                                        resolved_path: None,
                                        auth_state: PlaneAuthState::NotInstalled,
                                        models: Vec::new(),
                                        account_label: None,
                                        slash_commands: Vec::new(),
                                    },
                                    PlaneDescriptor {
                                        id: PlaneId::antigravity_acp(),
                                        kind: PlaneKind::AntigravityAcp,
                                        display_name: "Antigravity".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: true,
                                        resolved_path: Some(fake_agy_path),
                                        auth_state: PlaneAuthState::AuthRequired,
                                        models: Vec::new(),
                                        account_label: None,
                                        slash_commands: Vec::new(),
                                    },
                                ],
                                cx,
                            );
                        });
                        cx.new(|cx| {
                            let mut view = SettingsModalView::new(b, cx);
                            view.expanded_planes.insert(PlaneId::antigravity_acp());
                            view
                        })
                    },
                )
            })
            .await
            .expect("open settings labels window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());
        let theme = bridge.read_with(&vcx, |b, _| b.theme());

        // Check badge tones directly against theme amber / muted tokens.
        let (codex_merged, agy_merged) = bridge.read_with(&vcx, |b, _| {
            (
                b.merged_plane(&PlaneId::codex_app_server())
                    .expect("codex merged"),
                b.merged_plane(&PlaneId::antigravity_acp())
                    .expect("agy merged"),
            )
        });
        assert_eq!(
            plane_status_badge(
                &codex_merged,
                false,
                false,
                &PlaneLoginFlowState::Idle,
                theme
            ),
            ("Not installed", theme.surface_3, theme.ink_muted)
        );
        assert_eq!(
            plane_status_badge(&agy_merged, false, false, &PlaneLoginFlowState::Idle, theme),
            ("Sign-in required", theme.warn_well, theme.warn)
        );

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());

        // NotInstalled -> "Install" + "Configure" + "Not installed" badge, no login/reauth.
        assert_eq!(
            captured_label(&cap, "settings-plane-badge-codex_app_server"),
            Some("Not installed")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-install-codex_app_server"),
            Some("Install")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-toggle-codex_app_server"),
            Some("Configure")
        );
        assert!(vcx
            .debug_bounds("settings-plane-install-codex_app_server")
            .is_some());
        assert!(vcx
            .debug_bounds("settings-plane-login-codex_app_server")
            .is_none());

        // Installed + AuthRequired -> amber "Sign-in required" + "Sign in" in BOTH header and drawer.
        assert_eq!(
            captured_label(&cap, "settings-plane-badge-antigravity_acp"),
            Some("Sign-in required")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-login-antigravity_acp"),
            Some("Sign in")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-reauth-antigravity_acp"),
            Some("Sign in")
        );
        assert!(cap
            .labels
            .iter()
            .all(|(_, v)| v != "Sign in / Re-auth" && v != "Auth required"));
        assert!(vcx
            .debug_bounds("settings-plane-badge-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("settings-plane-login-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("settings-plane-reauth-antigravity_acp")
            .is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "NotInstalled and AuthRequired cards must keep 0 idle animations"
        );
    }

    #[gpui::test]
    async fn settings_workspace_startup_mode_segmented_control_persists(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path.clone(),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(960.0), px(720.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Workspace, cx);
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings workspace window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert_eq!(
            captured_label(&cap, "workspace.startup.agents"),
            Some("Agent only")
        );
        assert_eq!(
            captured_label(&cap, "workspace.startup.editor"),
            Some("Editor only")
        );
        assert_eq!(captured_label(&cap, "workspace.startup.both"), Some("Both"));
        assert!(vcx.debug_bounds("startup-mode-agents").is_some());
        assert!(vcx.debug_bounds("startup-mode-editor").is_some());
        assert!(vcx.debug_bounds("startup-mode-both").is_some());

        for (surface, expected_mode) in [
            (
                StartupSurface::Agents,
                skarn_protocol::StartupMode::AgentsStandalone,
            ),
            (
                StartupSurface::Editor,
                skarn_protocol::StartupMode::EditorOnly,
            ),
            (StartupSurface::Both, skarn_protocol::StartupMode::Both),
        ] {
            bridge.update(&mut vcx, |b, cx| {
                b.set_startup_surface(surface, cx);
            });
            vcx.run_until_parked();
            assert_eq!(
                bridge.read_with(&vcx, |b, _| b.preferred_startup_surface()),
                surface
            );
            let persisted =
                skarn_settings::Settings::load_from(&settings_path).expect("reload settings");
            assert_eq!(persisted.startup_mode, expected_mode);
        }

        // Re-check fresh boot honors saved StartupMode::EditorOnly with closed inline dock.
        let reloaded_rt = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        reloaded_rt
            .dispatch(skarn_protocol::RequestEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                request_id: skarn_protocol::RequestId::new("req-editor-only").unwrap(),
                core_instance_id: Some(reloaded_rt.core_instance_id()),
                workspace_id: None,
                session_id: None,
                payload: skarn_protocol::FrontendCommand::SetStartupMode {
                    mode: skarn_protocol::StartupMode::EditorOnly,
                },
            })
            .expect("persist EditorOnly");
        let fresh_bridge =
            vcx.update(|_, cx| cx.new(|cx| RuntimeBridge::with_runtime(reloaded_rt, false, cx)));
        assert_eq!(
            fresh_bridge.read_with(&vcx, |b, _| b.preferred_startup_surface()),
            StartupSurface::Editor
        );
        assert!(
            !fresh_bridge.read_with(&vcx, |b, _| b.editor_right_dock_open),
            "EditorOnly startup mode must open Editor window without the inline Agent dock"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Workspace startup mode segmented control must keep 0 idle animations"
        );
    }
}
