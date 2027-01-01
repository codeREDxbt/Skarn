use super::*;

impl SettingsModalView {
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
