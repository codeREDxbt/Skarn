use super::*;

impl ComposerView {
    pub(super) fn render_permission_mode_picker(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (mode, work_mode, is_scratch, is_trusted) = self.bridge.read_with(cx, |b, _| {
            (
                b.permission_mode,
                b.work_mode,
                b.is_scratch_mode(),
                b.is_active_workspace_trusted(),
            )
        });
        let in_plan_override =
            work_mode == ComposerWorkMode::Plan && mode != AgentModeDto::ReadOnly;
        let open = self.active_popover == Some(ActivePopover::PermissionMode);
        let (pill_icon, pill_label, is_autopilot) = if in_plan_override {
            (StudioIcon::Lock, "Read-only (Plan)", false)
        } else {
            match mode {
                AgentModeDto::ReadOnly => {
                    (StudioIcon::Lock, canonical_permission_label(mode), false)
                }
                AgentModeDto::Review => {
                    (StudioIcon::Shield, canonical_permission_label(mode), false)
                }
                AgentModeDto::Auto => (StudioIcon::Spark, canonical_permission_label(mode), false),
                AgentModeDto::Autopilot => {
                    (StudioIcon::Bolt, canonical_permission_label(mode), true)
                }
            }
        };
        let fg = if in_plan_override {
            t.ink_muted
        } else if is_autopilot {
            t.warn
        } else if mode == AgentModeDto::Auto {
            t.pyrite
        } else if open {
            t.ink_bright
        } else {
            t.ink_secondary
        };
        let bg = if in_plan_override {
            t.faint
        } else if is_autopilot {
            t.warn_well
        } else if open {
            t.surface_active
        } else if mode == AgentModeDto::Auto {
            t.tint_accent
        } else {
            t.surface
        };
        let border = if in_plan_override {
            t.grid_minor
        } else if is_autopilot {
            t.warn.alpha(0.7)
        } else if open || mode == AgentModeDto::Auto {
            t.pyrite
        } else {
            t.grid_minor
        };

        let pending_trust_mode = self.pending_trust_prompt_mode;
        let options = PERMISSION_MODE_OPTIONS;

        let perm_probe_sink = self.perm_trigger_bounds.clone();
        let perm_out_check = self.perm_trigger_bounds.clone();
        #[cfg(test)]
        let perm_bounds_sink = self.last_footer_bounds.clone();

        div()
            .id("composer-permission-mode-root")
            .relative()
            .flex_shrink_0()
            .child(
                div()
                    .id("composer-permission-mode-trigger")
                    .relative()
                    .h(px(20.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_2))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .hover(|s| s.border_color(if is_autopilot { t.warn } else { t.grid_major }))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        gpui::canvas(
                            move |b, _, _| {
                                perm_probe_sink.set(Some(b));
                                #[cfg(test)]
                                {
                                    perm_bounds_sink.borrow_mut().permission_mode = Some(b);
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        let reduce = cx.reduce_motion();
                        if this.active_popover == Some(ActivePopover::PermissionMode) {
                            this.set_active_popover(None, reduce);
                        } else {
                            this.set_active_popover(Some(ActivePopover::PermissionMode), reduce);
                            window.focus(&this.focus_handle, cx);
                        }
                        cx.notify();
                    }))
                    .child(icon(pill_icon, ICON_XS, fg))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(pill_label),
                    )
                    .child(icon(
                        if open {
                            StudioIcon::ChevronDown
                        } else {
                            StudioIcon::ChevronUp
                        },
                        ICON_XS,
                        if is_autopilot { t.warn } else { t.ink_muted },
                    )),
            )
            .when(open, |el| {
                let body = div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        if perm_out_check
                            .get()
                            .is_some_and(|b| b.contains(&ev.position))
                        {
                            return;
                        }
                        if this.active_popover == Some(ActivePopover::PermissionMode) {
                            this.set_active_popover(None, cx.reduce_motion());
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("WORKSPACE PERMISSIONS"),
                    )
                    .children(options.into_iter().enumerate().map(|(idx, (opt_mode, ic, title, desc))| {
                        let is_selected = mode == opt_mode;
                        let opt_is_autopilot = opt_mode == AgentModeDto::Autopilot;
                        let needs_trust = matches!(
                            opt_mode,
                            AgentModeDto::Auto | AgentModeDto::Autopilot
                        ) && !is_scratch && !is_trusted;
                        div()
                            .id(("composer-perm-opt", idx))
                            .w_full()
                            .px(px(SPACE_2))
                            .py(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(if is_selected && opt_is_autopilot {
                                t.warn_well
                            } else if is_selected {
                                t.surface_active
                            } else {
                                t.surface_floating
                            })
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if needs_trust {
                                    this.pending_trust_prompt_mode = Some(opt_mode);
                                    cx.notify();
                                    return;
                                }
                                this.pending_trust_prompt_mode = None;
                                this.set_active_popover(None, cx.reduce_motion());
                                this.bridge.update(cx, |b, cx| {
                                    b.set_permission_mode(opt_mode, cx);
                                });
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(SPACE_2))
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .h(px(16.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .child(icon(
                                                ic,
                                                ICON_SM,
                                                if opt_is_autopilot {
                                                    t.warn
                                                } else if is_selected {
                                                    t.pyrite
                                                } else {
                                                    t.ink_secondary
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(SPACE_HALF))
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_size(px(TYPE_META))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if opt_is_autopilot {
                                                        t.warn
                                                    } else if is_selected {
                                                        t.ink_bright
                                                    } else {
                                                        t.ink_primary
                                                    })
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
                            .when(is_selected, |row| {
                                row.child(icon(
                                    StudioIcon::Check,
                                    ICON_SM,
                                    if opt_is_autopilot { t.warn } else { t.pyrite },
                                ))
                            })
                    }))
                    .when_some(pending_trust_mode, |col, requested_mode| {
                        let prompt_label = if is_scratch {
                            "Open and trust a project folder first to enable Auto or Autopilot."
                        } else {
                            "This workspace is untrusted. Trust it first to enable Auto or Autopilot."
                        };
                        col.child(div().h(px(1.0)).mx(px(SPACE_2)).my(px(SPACE_HALF)).bg(t.grid_minor))
                            .child(
                                div()
                                    .id("composer-perm-trust-prompt")
                                    .p(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(t.warn_well)
                                    .border_1()
                                    .border_color(t.warn.alpha(0.55))
                                    .flex()
                                    .flex_col()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .text_size(px(TYPE_BADGE))
                                            .line_height(lh_ui(TYPE_BADGE))
                                            .text_color(t.ink_primary)
                                            .child(prompt_label),
                                    )
                                    .when(!is_scratch, |box_el| {
                                        box_el.child(
                                            div()
                                                .id("composer-perm-trust-and-switch")
                                                .h(px(24.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.pyrite)
                                                .hover(|s| s.opacity(0.92))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_META))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.pyrite_ink)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.pending_trust_prompt_mode = None;
                                                    this.set_active_popover(
                                                        None,
                                                        cx.reduce_motion(),
                                                    );
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.trust_active_workspace(cx);
                                                        b.set_permission_mode(requested_mode, cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(icon(StudioIcon::Shield, ICON_SM, t.pyrite_ink))
                                                .child("Trust folder"),
                                        )
                                    }),
                            )
                    })
                    .into_any_element();

                el.child(
                    div().absolute().top_0().left_0().child(
                        deferred(
                            anchored()
                                .anchor(Anchor::BottomLeft)
                                .offset(point(px(0.0), px(-6.0)))
                                .snap_to_window_with_margin(px(8.0))
                                .child(
                                    div()
                                        .id("composer-permission-popover")
                                        .w(px(292.0))
                                        .max_w_full()
                                        .p(px(SPACE_1))
                                        .rounded(px(RADIUS_MD))
                                        .bg(t.surface_floating)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .flex()
                                        .flex_col()
                                        .occlude()
                                        .on_scroll(|_, _, cx| cx.stop_propagation())
                                        .child(body),
                                ),
                        )
                        .priority(25),
                    ),
                )
            })
    }
}
