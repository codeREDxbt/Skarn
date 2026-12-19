//! Native Studio v3 Tabbed Settings Workstation Modal (`Ctrl+,` / `Esc`).
//!
//! Backed directly by `SkarnRuntime` + `skarn-settings` + `skarn-settings::keyring`.
//! Strictly BYOK-only: zero preselection bias, zero "Recommended" badges, honest
//! Windows Credential Manager copy, and reactive mineral theme switching.

use gpui::{div, prelude::*, px, Context, Entity, FontWeight, Render, SharedString, Window};

use crate::runtime_bridge::{RuntimeBridge, SettingsTab, StartupSurface, TranscriptViewMode};
use crate::theme::{StudioTheme, ThemeVariant, FONT_MONO, RADIUS_2, RADIUS_PILL, RADIUS_SM};
use crate::ui::{
    icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioIcon, StudioModal,
    StudioTextInput,
};
use crate::updates::{UpdateStatus, CURRENT_VERSION, REPOSITORY_URL};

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
        detail: "Google Gemini OpenAI-compatible",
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
        detail: "Any OpenAI-compatible gateway URL",
    },
];

pub struct SettingsModalView {
    bridge: Entity<RuntimeBridge>,
    base_url_input: Entity<StudioTextInput>,
    api_key_input: Entity<StudioTextInput>,
    selected_preset: Option<&'static str>,
    reveal_key: bool,
}

impl SettingsModalView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let (theme, current_url) =
            bridge.read_with(cx, |b, _| (b.theme(), b.api_key_status().base_url));
        let base_url_input = cx.new(|cx| {
            StudioTextInput::new(
                "settings-base-url-input",
                "https://api.openai.com/v1",
                theme,
                cx,
            )
            .with_value(current_url)
            .with_monospace(true)
        });
        let api_key_input = cx.new(|cx| {
            StudioTextInput::new("settings-api-key-input", "Paste API key…", theme, cx)
                .with_masked(true)
                .with_monospace(true)
        });

        cx.observe(&bridge, |this, bridge, cx| {
            let t = bridge.read(cx).theme();
            this.base_url_input
                .update(cx, |inp, cx| inp.set_theme(t, cx));
            this.api_key_input
                .update(cx, |inp, cx| inp.set_theme(t, cx));
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            base_url_input,
            api_key_input,
            selected_preset: None,
            reveal_key: false,
        }
    }

    pub fn sync_from_runtime(&mut self, cx: &mut Context<Self>) {
        let url = self.bridge.read(cx).api_key_status().base_url;
        if self.base_url_input.read(cx).value().is_empty() && !url.is_empty() {
            self.base_url_input
                .update(cx, |inp, cx| inp.set_value(url, cx));
        }
    }

    fn apply_preset(&mut self, preset: &'static ProviderPreset, cx: &mut Context<Self>) {
        self.selected_preset = Some(preset.id);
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
            .h(px(30.0))
            .px(px(10.0))
            .rounded(px(RADIUS_SM))
            .bg(if selected { t.elevated } else { t.surface })
            .border_l_2()
            .border_color(if selected {
                t.pyrite
            } else {
                t.surface.alpha(0.0)
            })
            .hover(|s| s.bg(t.surface_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(12.5))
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
            .child(icon(
                ic,
                13.5,
                if selected { t.pyrite } else { t.ink_muted },
            ))
            .child(label)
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
            None => "Bring your own key. Keys stay in Windows Credential Manager.".to_string(),
        };

        div()
            .id("settings-providers-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            // Connection status header card
            .child(
                div()
                    .p(px(12.0))
                    .rounded(px(RADIUS_SM))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child("Active provider connection"),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(RADIUS_PILL))
                                            .bg(badge_bg)
                                            .font_family(FONT_MONO)
                                            .text_size(px(10.0))
                                            .text_color(badge_fg)
                                            .child(badge_label),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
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
                    }),
            )
            // Provider preset grid (neutral cards — zero preselection bias)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("PROVIDER PRESETS"),
                    )
                    .child(div().flex().flex_wrap().gap(px(8.0)).children(
                        PROVIDER_PRESETS.iter().map(|preset| {
                            let selected = self.selected_preset == Some(preset.id);
                            div()
                                .id(SharedString::from(format!("preset-{}", preset.id)))
                                .w(px(184.0))
                                .p(px(10.0))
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
                                .gap(px(2.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply_preset(preset, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.ink_bright)
                                                .child(preset.label),
                                        )
                                        .when(!preset.needs_key, |row| {
                                            row.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(RADIUS_2))
                                                    .bg(t.ok_well)
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(9.5))
                                                    .text_color(t.ok)
                                                    .child("LOCAL"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.ink_muted)
                                        .child(preset.detail),
                                )
                        }),
                    )),
            )
            // Endpoint & masked API Key fields
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_secondary)
                                    .child("Base URL"),
                            )
                            .child(self.base_url_input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.ink_secondary)
                                            .child("API Key (stored in OS keyring)"),
                                    )
                                    .child(
                                        div()
                                            .id("settings-toggle-reveal-key")
                                            .cursor_pointer()
                                            .text_size(px(11.0))
                                            .text_color(t.ink_muted)
                                            .hover(|s| s.text_color(t.ink_bright))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.reveal_key = !this.reveal_key;
                                                let masked = !this.reveal_key;
                                                this.api_key_input.update(cx, |inp, cx| {
                                                    inp.set_masked(masked, cx);
                                                });
                                                cx.notify();
                                            }))
                                            .child(if self.reveal_key { "Hide" } else { "Show" }),
                                    ),
                            )
                            .child(self.api_key_input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                StudioButton::new(
                                    "settings-test-connect-btn",
                                    if is_connecting {
                                        "Testing…"
                                    } else {
                                        "Test & Save"
                                    },
                                    t,
                                    ButtonVariant::Accent,
                                    Some(if is_connecting {
                                        StudioIcon::Spinner
                                    } else {
                                        StudioIcon::Check
                                    }),
                                    is_connecting,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.connect_clicked(cx);
                                    },
                                )),
                            ),
                    ),
            )
            // Connection test feedback banner
            .when_some(feedback, |col, fb| match fb {
                Ok(msg) => col.child(StudioCallout::render(t, CalloutTone::Ok, msg, None, None)),
                Err(err) => col.child(StudioCallout::render(
                    t,
                    CalloutTone::Error,
                    "Connection failed",
                    Some(err.into()),
                    None,
                )),
            })
            // Default model selector (when catalog available)
            .when(!models.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .pt(px(4.0))
                        .border_t_1()
                        .border_color(t.grid_minor)
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.ink_muted)
                                .child("DEFAULT MODEL"),
                        )
                        .child(div().flex().flex_col().gap(px(2.0)).children(
                            models.into_iter().take(12).map(|m| {
                                let is_active = active_model_id.as_deref() == Some(m.id.as_str());
                                let model_id = m.id.clone();
                                div()
                                    .id(SharedString::from(format!("settings-model-{}", m.id)))
                                    .h(px(28.0))
                                    .px(px(8.0))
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
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let chosen = model_id.clone();
                                        this.bridge.update(cx, |b, cx| {
                                            b.select_model(chosen, cx);
                                        });
                                    }))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(11.5))
                                            .text_color(if is_active {
                                                t.ink_bright
                                            } else {
                                                t.ink_primary
                                            })
                                            .child(m.display_name),
                                    )
                                    .when(is_active, |row| {
                                        row.child(icon(StudioIcon::Check, 12.0, t.pyrite))
                                    })
                            }),
                        )),
                )
            })
    }

    fn render_appearance_tab(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (active_theme, default_view_mode, startup_surface, local_only, sound_cues_enabled) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.theme_variant,
                    b.default_view_mode,
                    b.startup_surface,
                    b.local_only,
                    b.sound_cues_enabled,
                )
            });

        div()
            .id("settings-appearance-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(20.0))
            // Mineral theme selector
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("MINERAL THEME"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.0))
                            .children(ThemeVariant::ALL.into_iter().map(|variant| {
                                let preview = variant.palette();
                                let selected = variant == active_theme;
                                div()
                                    .id(SharedString::from(format!(
                                        "theme-card-{}",
                                        variant.settings_key()
                                    )))
                                    .flex_1()
                                    .min_w_0()
                                    .p(px(10.0))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if selected { t.surface_active } else { t.surface })
                                    .border_1()
                                    .border_color(if selected { t.pyrite } else { t.grid_minor })
                                    .hover(|s| s.border_color(t.grid_intersect))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| b.set_theme(variant, cx));
                                    }))
                                    // Mini swatch strip showing actual calibrated surface + accent
                                    .child(
                                        div()
                                            .h(px(24.0))
                                            .w_full()
                                            .rounded(px(RADIUS_2))
                                            .bg(preview.ground)
                                            .border_1()
                                            .border_color(preview.grid_major)
                                            .px(px(6.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .w(px(10.0))
                                                    .h(px(10.0))
                                                    .rounded(px(RADIUS_PILL))
                                                    .bg(preview.pyrite),
                                            )
                                            .child(
                                                div()
                                                    .w(px(18.0))
                                                    .h(px(4.0))
                                                    .rounded(px(RADIUS_PILL))
                                                    .bg(preview.ink_primary),
                                            )
                                            .child(
                                                div()
                                                    .w(px(12.0))
                                                    .h(px(4.0))
                                                    .rounded(px(RADIUS_PILL))
                                                    .bg(preview.ok),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.ink_bright)
                                                    .child(variant.label()),
                                            )
                                            .when(selected, |r| {
                                                r.child(icon(StudioIcon::Check, 12.0, t.pyrite))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.ink_muted)
                                            .child(variant.subtitle()),
                                    )
                            })),
                    ),
            )
            // Startup surface selector (Agents | Editor | Both)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("STARTUP SURFACE"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .children(StartupSurface::ALL.into_iter().map(|surface| {
                                let selected = surface == startup_surface;
                                div()
                                    .id(SharedString::from(format!(
                                        "startup-surface-{}",
                                        surface.key()
                                    )))
                                    .flex_1()
                                    .min_w_0()
                                    .p(px(10.0))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if selected { t.surface_active } else { t.surface })
                                    .border_1()
                                    .border_color(if selected { t.pyrite } else { t.grid_minor })
                                    .hover(|s| s.border_color(t.grid_intersect))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.set_startup_surface(surface, cx);
                                        });
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if selected {
                                                        t.ink_bright
                                                    } else {
                                                        t.ink_primary
                                                    })
                                                    .child(surface.label()),
                                            )
                                            .when(selected, |r| {
                                                r.child(icon(StudioIcon::Check, 11.5, t.pyrite))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(t.ink_muted)
                                            .child(surface.subtitle()),
                                    )
                            })),
                    ),
            )
            // Default transcript view mode
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("DEFAULT TRANSCRIPT VIEW MODE"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.0))
                            .children(TranscriptViewMode::ALL.into_iter().map(|mode| {
                                let selected = mode == default_view_mode;
                                div()
                                    .id(SharedString::from(format!(
                                        "default-view-{}",
                                        mode.key()
                                    )))
                                    .h(px(30.0))
                                    .px(px(12.0))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if selected { t.surface_active } else { t.surface })
                                    .border_1()
                                    .border_color(if selected { t.pyrite } else { t.grid_minor })
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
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
                                    .child(mode.label())
                            })),
                    ),
            )
            // Local-only privacy mode toggle
            .child(
                div()
                    .p(px(12.0))
                    .rounded(px(RADIUS_SM))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(if local_only { t.ok } else { t.grid_minor })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(10.0))
                            .child(div().pt(px(2.0)).child(icon(
                                StudioIcon::Lock,
                                15.0,
                                if local_only { t.ok } else { t.ink_muted },
                            )))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child("Local-only privacy mode"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.ink_secondary)
                                            .child("Blocks cloud decision providers at the orchestrator boundary."),
                                    ),
                            ),
                    )
                    .child(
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
                        })),
                    ),
            )
            // Optional OS sound cues toggle
            .child(
                div()
                    .p(px(12.0))
                    .rounded(px(RADIUS_SM))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(if sound_cues_enabled {
                        t.pyrite
                    } else {
                        t.grid_minor
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(10.0))
                            .child(div().pt(px(2.0)).child(icon(
                                StudioIcon::Bell,
                                15.0,
                                if sound_cues_enabled {
                                    t.pyrite
                                } else {
                                    t.ink_muted
                                },
                            )))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child("Notification sound cues"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.ink_secondary)
                                            .child("Play subtle Windows system cues on turn completion, approvals, and workflow finish."),
                                    ),
                            ),
                    )
                    .child(
                        StudioButton::new(
                            "settings-sound-cues-toggle",
                            if sound_cues_enabled { "Enabled" } else { "Muted" },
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
                        })),
                    ),
            )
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
                Some("Querying GitHub Releases for a newer Skarn GPUI build.".into()),
            )),
            UpdateStatus::UpToDate { checked_version } => Some((
                CalloutTone::Ok,
                "You are up to date".to_string(),
                Some(format!(
                    "Skarn v{checked_version} is the latest available GPUI release."
                )),
            )),
            UpdateStatus::UpdateAvailable(info) => Some((
                CalloutTone::Info,
                format!("Update available: {}", info.latest_tag),
                Some(if info.installer_available {
                    "Signed/checksummed Windows installer is ready. Download & Install verifies SHA-256 before launching."
                        .to_string()
                } else {
                    format!(
                        "Release found at {}, but no Skarn-Setup installer + .sha256 pair is attached.",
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
                    "Downloading & verifying installer…".to_string(),
                    Some(detail),
                ))
            }
            UpdateStatus::Installing => Some((
                CalloutTone::Ok,
                "Launching installer…".to_string(),
                Some("Skarn will reopen automatically after the upgrade completes.".into()),
            )),
            UpdateStatus::BlockedLocalOnly => Some((
                CalloutTone::Warn,
                "Blocked by Local-only privacy mode".to_string(),
                Some("Zero outbound update checks occur while Local-only mode is enabled.".into()),
            )),
            UpdateStatus::Disabled(msg) => Some((
                CalloutTone::Info,
                "Release channel not active".to_string(),
                Some(msg.clone()),
            )),
            UpdateStatus::Failed(msg) => Some((
                CalloutTone::Error,
                "Update error".to_string(),
                Some(msg.clone()),
            )),
        };

        let installable_release = match &status {
            UpdateStatus::UpdateAvailable(info) if info.newer && info.installer_available => {
                Some(info.latest_tag.clone())
            }
            _ => None,
        };

        div()
            .id("settings-updates-pane")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child("Updates"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.ink_secondary)
                            .child("Verify SHA-256 checksums before launching native Windows installers from GitHub Releases."),
                    ),
            )
            // Current version card
            .child(
                div()
                    .p(px(12.0))
                    .rounded(px(RADIUS_SM))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_muted)
                                    .child("CURRENT VERSION"),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(format!("v{CURRENT_VERSION}")),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.5))
                                    .text_color(t.ink_muted)
                                    .child(REPOSITORY_URL),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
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
                    ),
            )
            // Status callout
            .when_some(status_callout, |col, (tone, title, detail)| {
                col.child(StudioCallout::render(
                    t,
                    tone,
                    title,
                    detail.map(SharedString::from),
                    None,
                ))
            })
            // Automatic startup check toggle
            .child(
                div()
                    .p(px(12.0))
                    .rounded(px(RADIUS_SM))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(if auto_check && !local_only {
                        t.pyrite
                    } else {
                        t.grid_minor
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(10.0))
                            .child(div().pt(px(2.0)).child(icon(
                                StudioIcon::Shield,
                                15.0,
                                if auto_check && !local_only {
                                    t.pyrite
                                } else {
                                    t.ink_muted
                                },
                            )))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child("Check automatically on startup"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.ink_secondary)
                                            .child("Shows a non-intrusive toast when a newer GPUI release is found. Always skipped in Local-only mode."),
                                    ),
                            ),
                    )
                    .child(
                        StudioButton::new(
                            "settings-auto-update-toggle",
                            if auto_check { "Enabled" } else { "Off" },
                            t,
                            if auto_check {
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
                        })),
                    ),
            )
    }
}

impl Render for SettingsModalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, active_tab) = self
            .bridge
            .read_with(cx, |b, _| (b.theme(), b.settings_tab));
        let bridge_for_backdrop = self.bridge.clone();

        let body = div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            // Modal header
            .child(
                div()
                    .h(px(46.0))
                    .w_full()
                    .px(px(16.0))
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
                            .gap(px(8.0))
                            .child(icon(StudioIcon::Settings, 15.0, t.pyrite))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child("Settings"),
                            )
                            .child(
                                div()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.0))
                                    .text_color(t.ink_muted)
                                    .child("Ctrl+,"),
                            ),
                    )
                    .child(
                        StudioButton::icon_only(
                            "settings-close-btn",
                            t,
                            StudioIcon::Close,
                            28.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.close_settings(cx));
                        })),
                    ),
            )
            // Split rail + content pane
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .bg(t.ground)
                    .child(
                        div()
                            .w(px(180.0))
                            .h_full()
                            .flex_shrink_0()
                            .bg(t.surface)
                            .border_r_1()
                            .border_color(t.grid_major)
                            .p(px(10.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(self.render_tab_btn(
                                SettingsTab::Providers,
                                active_tab,
                                "Providers",
                                StudioIcon::Spark,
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
                            )),
                    )
                    .child(match active_tab {
                        SettingsTab::Providers => {
                            self.render_providers_tab(t, cx).into_any_element()
                        }
                        SettingsTab::Appearance => {
                            self.render_appearance_tab(t, cx).into_any_element()
                        }
                        SettingsTab::Updates => self.render_updates_tab(t, cx).into_any_element(),
                    }),
            )
            .into_any_element();

        StudioModal::render(
            "settings-modal-overlay",
            t,
            780.0,
            560.0,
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
                current_version: "0.1.0".into(),
                latest_tag: "v0.1.1".into(),
                newer: true,
                release_url: format!("{REPOSITORY_URL}/releases/tag/v0.1.1"),
                installer_available: true,
                installer: Some(ReleaseAsset {
                    name: "Skarn-Setup-0.1.1.exe".into(),
                    download_url: "https://example.invalid/Skarn-Setup-0.1.1.exe".into(),
                    size: 1024,
                }),
                checksum: Some(ReleaseAsset {
                    name: "Skarn-Setup-0.1.1.exe.sha256".into(),
                    download_url: "https://example.invalid/Skarn-Setup-0.1.1.exe.sha256".into(),
                    size: 64,
                }),
            });
            cx.notify();
        });
        vcx.run_until_parked();
    }
}
