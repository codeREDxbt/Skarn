//! Native Studio v3 Tabbed Settings Workstation Modal (`Ctrl+,` / `Esc`).
//!
//! Backed directly by `SkarnRuntime` + `skarn-settings` + `skarn-settings::keyring`.
//! Strictly BYOK-only: zero preselection bias, zero "Recommended" badges, honest
//! Windows Credential Manager copy, and reactive mineral theme switching.

use gpui::{div, prelude::*, px, Context, Entity, FontWeight, Render, SharedString, Window};

use crate::runtime_bridge::{RuntimeBridge, SettingsTab, StartupSurface, TranscriptViewMode};
use crate::theme::{
    mono_label, mono_metric, tabular_nums, StudioTheme, ThemeVariant, FONT_MONO, RADIUS_2,
    RADIUS_PILL, RADIUS_SM, SIDEBAR_ACCENT_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5,
    SPACE_HALF, TYPE_BADGE, TYPE_BODY, TYPE_COMPACT, TYPE_HEADING, TYPE_META, TYPE_UI,
};
use crate::ui::{
    brand_for_provider, icon, render_brand_icon, spinner_icon, studio_tooltip, ButtonVariant,
    CalloutTone, StudioButton, StudioCallout, StudioIcon, StudioKeycap, StudioModal,
    StudioTextInput, StudioToggleRow, BRAND_MD, ICON_MD, ICON_SM,
};
use crate::updates::{UpdateStatus, CURRENT_VERSION, REPOSITORY_URL};

pub(crate) const UPDATES_CHECKING_DETAIL: &str =
    "Checking GitHub Releases for a newer version of Skarn.";
pub(crate) const UPDATES_PAUSED_TITLE: &str = "Updates paused";
pub(crate) const UPDATES_SUBTITLE: &str =
    "Verify SHA-256 checksums before launching Windows installers from GitHub Releases.";
pub(crate) const UPDATES_AUTO_CHECK_DESC: &str =
    "Notify when a newer version is published on GitHub Releases. Skipped in Local-only mode.";
pub(crate) const SETTINGS_PROVIDERS_KEY_NOTE: &str =
    "Bring your own key. Keys stay in Windows Credential Manager.";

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
    model_filter_query: String,
    selected_preset: Option<&'static str>,
    reveal_key: bool,
    content_scroll: gpui::ScrollHandle,
    #[cfg(test)]
    bounds_capture: std::rc::Rc<std::cell::RefCell<SettingsBoundsCapture>>,
}

impl SettingsModalView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let (theme, current_url) =
            bridge.read_with(cx, |b, _| (b.theme(), b.api_key_status().base_url));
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

        cx.observe(&bridge, |this, bridge, cx| {
            let t = bridge.read(cx).theme();
            this.base_url_input
                .update(cx, |inp, cx| inp.set_theme(t, cx));
            this.api_key_input
                .update(cx, |inp, cx| inp.set_theme(t, cx));
            this.model_filter_input
                .update(cx, |inp, cx| inp.set_theme(t, cx));
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            base_url_input,
            api_key_input,
            model_filter_input,
            model_filter_query: String::new(),
            selected_preset: None,
            reveal_key: false,
            content_scroll: gpui::ScrollHandle::new(),
            #[cfg(test)]
            bounds_capture: std::rc::Rc::new(std::cell::RefCell::new(
                SettingsBoundsCapture::default(),
            )),
        }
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
                            .child("Providers & Models"),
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
            startup_surface,
            local_only,
            sound_cues_enabled,
            rich_composer_enabled,
            auto_open_task_list,
        ) = self.bridge.read_with(cx, |b, _| {
            (
                b.theme_variant,
                b.default_view_mode,
                b.startup_surface,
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
            // Startup surface selector (Agents | Editor | Both)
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
                            .child("STARTUP SURFACE"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap(px(SPACE_2))
                            .children(StartupSurface::ALL.into_iter().map(|surface| {
                                let selected = surface == startup_surface;
                                let card = div()
                                    .id(SharedString::from(format!(
                                        "startup-surface-{}",
                                        surface.key()
                                    )))
                                    .relative()
                                    .flex_1()
                                    .min_w(px(140.0))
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
                                    .gap(px(SPACE_HALF))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.set_startup_surface(surface, cx);
                                        });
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
                                                    .truncate()
                                                    .text_size(px(TYPE_UI))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if selected {
                                                        t.ink_bright
                                                    } else {
                                                        t.ink_primary
                                                    })
                                                    .child(surface.label()),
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
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_muted)
                                            .child(surface.subtitle()),
                                    );
                                #[cfg(test)]
                                let card = card.child(probe_card(
                                    self.bounds_capture.clone(),
                                    match surface {
                                        StartupSurface::Agents => "appearance.startup.agents",
                                        StartupSurface::Editor => "appearance.startup.editor",
                                        StartupSurface::Both => "appearance.startup.both",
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
        let (active_project, is_scratch, is_trusted) = self.bridge.read_with(cx, |b, _| {
            (
                b.active_project(),
                b.is_scratch_mode(),
                b.is_active_workspace_trusted(),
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
                                "Mutating tools still ask for approval until you trust a folder.",
                            ),
                    ),
            )
            .child(project_card)
            .child(trust_card)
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
            // Automatic startup check toggle
            .child(auto_update_card)
    }
}

impl Render for SettingsModalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.bounds_capture.borrow_mut().cards.clear();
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
            .w(px(180.0))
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
        run_bounds_sweep_for_size(cx, 900.0, 620.0, true).await;
        run_bounds_sweep_for_size(cx, 1280.0, 800.0, true).await;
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
}
