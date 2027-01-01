use super::*;

impl SettingsModalView {
    pub(super) fn render_workspace_tab(
        &self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
}
