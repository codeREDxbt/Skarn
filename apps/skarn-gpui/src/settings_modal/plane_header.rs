use super::coding_planes::PlaneCardState;
use super::*;

pub(super) struct PlaneHeader<'a> {
    pub(super) pid_toggle: PlaneId,
    pub(super) pid_manual_toggle: PlaneId,
    pub(super) pid_update: PlaneId,
    pub(super) pid_install: PlaneId,
    pub(super) pid_login: PlaneId,
    pub(super) plane_kind: PlaneKind,
    pub(super) label: &'a String,
    pub(super) version_label: Option<String>,
    pub(super) badge_label: &'static str,
    pub(super) badge_bg: gpui::Rgba,
    pub(super) badge_fg: gpui::Rgba,
    pub(super) account_label: &'a Option<String>,
    pub(super) custom_target_for_install: &'a Option<String>,
    pub(super) setup_cmds: &'a Option<skarn_runtime::PlaneSetupCommands>,
    pub(super) latest_version: &'a Option<String>,
    pub(super) is_dark: bool,
    pub(super) is_auth_req: bool,
    pub(super) is_updating: bool,
    pub(super) has_update: bool,
    pub(super) can_self_update: bool,
    pub(super) is_redetecting: bool,
    pub(super) expanded: bool,
    pub(super) manual_expanded: bool,
}

impl SettingsModalView {
    pub(super) fn render_plane_header(
        &self,
        state: &PlaneCardState<'_>,
        header: PlaneHeader<'_>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let PlaneCardState {
            pid,
            is_installed,
            is_installing,
            is_uninstalling,
            is_authenticated,
            is_streaming,
            is_login_pending,
            is_antigravity,
            is_agy_login_active,
            auth_action_label,
            local_only,
        } = *state;
        let PlaneHeader {
            pid_toggle,
            pid_manual_toggle,
            pid_update,
            pid_install,
            pid_login,
            plane_kind,
            label,
            version_label,
            badge_label,
            badge_bg,
            badge_fg,
            account_label,
            custom_target_for_install,
            setup_cmds,
            latest_version,
            is_dark,
            is_auth_req,
            is_updating,
            has_update,
            can_self_update,
            is_redetecting,
            expanded,
            manual_expanded,
        } = header;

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
                    .when_some(
                        account_label
                            .clone()
                            .filter(|_| is_installed && !is_auth_req),
                        |row, acct| {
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
                        },
                    ),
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
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let target = pid_install.clone();
                                    let dir = target_dir.clone();
                                    let _ = this.bridge.update(cx, |b, cx| {
                                        b.install_plane_cli_with_cx(target, dir, cx)
                                    });
                                },
                            )),
                        )
                        .when(setup_cmds.is_some(), |a| {
                            a.child(
                                StudioButton::new(
                                    SharedString::from(format!(
                                        "settings-plane-manual-{}",
                                        pid.as_str()
                                    )),
                                    if manual_expanded {
                                        "Hide cmd"
                                    } else {
                                        "Manual"
                                    },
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
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if !this.expanded_manual_planes.remove(&pid_manual_toggle) {
                                            this.expanded_manual_planes
                                                .insert(pid_manual_toggle.clone());
                                        }
                                        cx.notify();
                                    },
                                )),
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
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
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
                                    },
                                )),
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
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            let bridge = this.bridge.clone();
                                            cx.defer(move |cx| {
                                                let _ = bridge.update(cx, |b, cx| {
                                                    b.redetect_planes_with_cx(cx)
                                                });
                                            });
                                        },
                                    )),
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
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let target = pid_update.clone();
                                    let _ = this
                                        .bridge
                                        .update(cx, |b, cx| b.update_plane_cli_with_cx(target, cx));
                                },
                            )),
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
                            SharedString::from(format!("settings-plane-toggle-{}", pid.as_str())),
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
            )
    }
}
