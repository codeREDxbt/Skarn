use super::*;

impl SettingsModalView {
    pub(super) fn render_cli_updates_section(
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
}
