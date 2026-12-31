use super::*;

impl ComposerView {
    pub(super) fn render_mention_popover(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.active_popover != Some(ActivePopover::Mention) {
            return None;
        }
        let items = self.mention_items.clone();
        let active_ix = self.completion_index;
        let query = self.mention_query.clone();

        let body = div()
            .id("composer-mention-scroll")
            .max_h(px(260.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.set_active_popover(None, cx.reduce_motion());
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .text_size(px(TYPE_META))
                    .text_color(t.ink_muted)
                    .child(div().flex_shrink_0().child("Mentions"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .child(format!("@{query}")),
                    ),
            )
            .when(items.is_empty(), |col| {
                col.child(
                    div()
                        .px(px(SPACE_2))
                        .py(px(SPACE_2))
                        .text_size(px(TYPE_UI))
                        .text_color(t.ink_muted)
                        .child("No matching files, folders, or skills"),
                )
            })
            .children(items.into_iter().enumerate().map(|(ix, item)| {
                let selected = ix == active_ix;
                let ic = match item.kind {
                    MentionEntryKindDto::Folder => StudioIcon::Folder,
                    MentionEntryKindDto::Skill => StudioIcon::Spark,
                    MentionEntryKindDto::Rule => StudioIcon::Shield,
                    _ => StudioIcon::File,
                };
                div()
                    .id(SharedString::from(format!("mention-opt-{ix}")))
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_SM))
                    .bg(if selected {
                        t.surface_active
                    } else {
                        t.surface_floating
                    })
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener({
                        let chosen = item.clone();
                        move |this, _, window, cx| {
                            this.apply_mention(&chosen, window, cx);
                        }
                    }))
                    .child(icon(
                        ic,
                        ICON_SM,
                        if selected { t.pyrite } else { t.ink_muted },
                    ))
                    .child(
                        div().flex_1().min_w_0().flex().flex_col().child(
                            div()
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_META))
                                .text_color(if selected {
                                    t.ink_bright
                                } else {
                                    t.ink_primary
                                })
                                .child(item.path.clone()),
                        ),
                    )
            }))
            .into_any_element();

        Some(
            div().absolute().top_0().left_0().child(
                deferred(
                    anchored()
                        .anchor(Anchor::BottomLeft)
                        .offset(point(px(0.0), px(-6.0)))
                        .snap_to_window_with_margin(px(8.0))
                        .child(
                            div()
                                .id("composer-mention-popover")
                                .w(px(340.0))
                                .max_w_full()
                                .p(px(SPACE_1))
                                .rounded(px(RADIUS_MD))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.grid_major)
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_HALF))
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .child(body),
                        ),
                )
                .priority(20),
            ),
        )
    }

    pub(super) fn render_slash_popover(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.active_popover != Some(ActivePopover::Slash) {
            return None;
        }
        let items = self.slash_items.clone();
        let active_ix = self.completion_index;
        let query = self.slash_query.clone();
        let plane_section_label = self.bridge.read_with(cx, |b, _| {
            let plane = b.active_session_plane();
            plane_display_label(&plane).to_string()
        });
        let has_plane_items = items.iter().any(|i| i.section == SlashItemSection::Plane);
        let has_skarn_items = items.iter().any(|i| i.section == SlashItemSection::Skarn);
        let mut rendered_rows = Vec::with_capacity(items.len() + 2);
        let mut last_section: Option<SlashItemSection> = None;
        for (ix, item) in items.iter().enumerate() {
            if last_section != Some(item.section) && (has_plane_items || has_skarn_items) {
                last_section = Some(item.section);
                let (sec_id, sec_label, sec_debug) = match item.section {
                    SlashItemSection::Plane => (
                        "composer-slash-section-plane",
                        plane_section_label.clone(),
                        "composer-slash-section-plane",
                    ),
                    SlashItemSection::Skarn => (
                        "composer-slash-section-skarn",
                        "Skarn".to_string(),
                        "composer-slash-section-skarn",
                    ),
                };
                rendered_rows.push(
                    div()
                        .id(SharedString::from(format!("{sec_id}-{ix}")))
                        .debug_selector(move || sec_debug.to_string())
                        .w_full()
                        .min_w_0()
                        .px(px(SPACE_2))
                        .pt(px(if ix == 0 { SPACE_HALF } else { SPACE_1 }))
                        .pb(px(SPACE_HALF))
                        .font_family(FONT_MONO)
                        .text_size(px(TYPE_BADGE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_muted)
                        .child(sec_label)
                        .into_any_element(),
                );
            }
            let selected = ix == active_ix;
            let ic = match item.id {
                "plane" => StudioIcon::Spark,
                "new" => StudioIcon::Plus,
                "plan" => StudioIcon::Shield,
                "review" => StudioIcon::GitBranch,
                "skill" => StudioIcon::Spark,
                _ => StudioIcon::Terminal,
            };
            let cmd_sel = item.title.clone();
            let hint = item.input_hint.clone();
            rendered_rows.push(
                div()
                    .id(SharedString::from(format!("slash-opt-{ix}")))
                    .debug_selector(move || format!("slash-opt-command-{cmd_sel}"))
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_SM))
                    .bg(if selected {
                        t.surface_active
                    } else {
                        t.surface_floating
                    })
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .on_mouse_down(MouseButton::Left, {
                        let chosen = item.clone();
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.apply_slash(&chosen, window, cx);
                        })
                    })
                    .child(icon(
                        ic,
                        ICON_SM,
                        if selected { t.pyrite } else { t.ink_muted },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if selected {
                                                t.ink_bright
                                            } else {
                                                t.ink_primary
                                            })
                                            .child(item.command.clone()),
                                    )
                                    .when_some(hint, |r, h| {
                                        r.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child(h),
                                        )
                                    }),
                            )
                            .when(!item.description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child(item.description.clone()),
                                )
                            }),
                    )
                    .when(item.badge != "plane", |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .px(px(SPACE_1))
                                .py(px(SPACE_HALF))
                                .rounded(px(RADIUS_2))
                                .bg(t.surface)
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(item.badge),
                        )
                    })
                    .into_any_element(),
            );
        }

        let body = div()
            .id("composer-slash-scroll")
            .track_scroll(&self.slash_popup_scroll)
            .max_h(px(260.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.set_active_popover(None, cx.reduce_motion());
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .text_size(px(TYPE_META))
                    .text_color(t.ink_muted)
                    .child(div().flex_shrink_0().child("Slash commands"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .child(format!("/{query}")),
                    ),
            )
            .when(items.is_empty(), |col| {
                col.child(
                    div()
                        .px(px(SPACE_2))
                        .py(px(SPACE_2))
                        .text_size(px(TYPE_UI))
                        .text_color(t.ink_muted)
                        .child("No matching commands or skills"),
                )
            })
            .children(rendered_rows)
            .into_any_element();

        Some(
            div().absolute().top_0().left_0().child(
                deferred(
                    anchored()
                        .anchor(Anchor::BottomLeft)
                        .offset(point(px(0.0), px(-6.0)))
                        .snap_to_window_with_margin(px(8.0))
                        .child(
                            div()
                                .id("composer-slash-popover")
                                .w(px(340.0))
                                .max_w_full()
                                .p(px(SPACE_1))
                                .rounded(px(RADIUS_MD))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.grid_major)
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_HALF))
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .child(body),
                        ),
                )
                .priority(20),
            ),
        )
    }
}
