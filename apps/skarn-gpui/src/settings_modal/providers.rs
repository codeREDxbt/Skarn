use super::*;

impl SettingsModalView {
    pub(super) fn apply_preset(&mut self, preset: &'static ProviderPreset, cx: &mut Context<Self>) {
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

    pub(super) fn render_providers_tab(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (status, operation, feedback, models, active_model_id) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.api_key_status(),
                    b.provider_operation,
                    b.provider_feedback.clone(),
                    b.available_models(),
                    b.effective_model_id(),
                )
            });

        use crate::runtime_bridge::ProviderOperation;
        let is_connecting = operation == Some(ProviderOperation::Connect);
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
                        if operation == Some(ProviderOperation::Disconnect) {
                            "Disconnecting…"
                        } else {
                            "Disconnect"
                        },
                        t,
                        ButtonVariant::Danger,
                        Some(StudioIcon::Trash),
                        operation.is_some(),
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
                            operation.is_some(),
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
}
