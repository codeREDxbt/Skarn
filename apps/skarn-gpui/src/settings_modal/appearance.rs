use super::*;

impl SettingsModalView {
    pub(super) fn render_appearance_tab(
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
}
