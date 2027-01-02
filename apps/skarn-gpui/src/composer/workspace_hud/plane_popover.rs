use super::*;

impl ComposerView {
    pub(super) fn append_plane_section(
        &self,
        body: gpui::Stateful<gpui::Div>,
        t: StudioTheme,
        state: PlaneSection<'_>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let PlaneSection {
            available_planes,
            active_plane,
            plane_updates,
            plane_installs,
            streaming_planes,
            auth_required_planes,
            ws_local_only,
            is_streaming,
            plane_updates_checking,
            is_dark,
            plane_err,
        } = state;
        #[cfg(test)]
        let hud_ws_pop_sink = self.last_hud_bounds.clone();

        body
            // Section 1: Execution Plane
            .child(
                div()
                    .px(px(SPACE_2))
                    .pt(px(SPACE_1))
                    .pb(px(SPACE_1))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("EXECUTION PLANE"),
                    )
                    .child(
                        div()
                            .id("execution-plane-check-updates")
                            .px(px(SPACE_1))
                            .py(px(SPACE_HALF))
                            .rounded(px(RADIUS_2))
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .flex_shrink_0()
                            .when(!plane_updates_checking, |btn| {
                                btn.cursor_pointer().hover(|s| s.bg(t.surface_hover))
                            })
                            .when(plane_updates_checking, |btn| btn.opacity(0.6))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if plane_updates_checking {
                                    return;
                                }
                                let _ = this
                                    .bridge
                                    .update(cx, |b, cx| b.check_plane_updates_with_cx(cx));
                                cx.notify();
                            }))
                            .child(icon(StudioIcon::Refresh, ICON_XS, t.ink_muted))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_muted)
                                    .child(if plane_updates_checking {
                                        "Checking…"
                                    } else {
                                        "Check updates"
                                    }),
                            ),
                    ),
            )
            .when(is_streaming, |col| {
                col.child(
                    div()
                        .px(px(SPACE_2))
                        .pb(px(SPACE_HALF))
                        .text_size(px(TYPE_BADGE))
                        .text_color(t.warn)
                        .child("Wait for turn to finish"),
                )
            })
            .children(
                available_planes
                    .into_iter()
                    .enumerate()
                    .map(|(idx, plane)| {
                        let is_active = plane.id == active_plane.id;
                        let is_auth_req =
                            plane.available && auth_required_planes.contains(&plane.id);
                        let block_reason =
                            plane_switch_block_reason(&plane, is_active, is_streaming);
                        let is_disabled = !is_active && block_reason.is_some();
                        let cap_pills = plane_capability_pills(plane.capabilities);
                        let plane_label = plane_display_label(&plane).to_string();
                        let is_skarn_native = plane.kind == PlaneKind::NativeSkarn;
                        let target_id = plane.id.clone();
                        let setup_id = plane.id.clone();
                        let install_id = plane.id.clone();
                        let login_id = plane.id.clone();
                        let update_id = plane.id.clone();
                        let update_info = plane_updates.get(&plane.id).cloned();
                        let is_installing = matches!(
                            plane_installs.get(&plane.id),
                            Some(skarn_protocol::PlaneInstallState::Installing { .. })
                        );
                        let plane_busy_streaming = streaming_planes.contains(&plane.id);
                        let inline_installed_tag = update_info
                            .as_ref()
                            .and_then(|u| u.installed_version.as_ref().map(|v| format!("v{v}")));
                        let caps_tooltip = (!cap_pills.is_empty())
                            .then(|| format!("Capabilities: {}", cap_pills.join(" · ")));
                        #[cfg(test)]
                        let native_row_sink = hud_ws_pop_sink.clone();
                        #[cfg(test)]
                        let native_label_sink = hud_ws_pop_sink.clone();

                        let row_sel_id = plane.id.clone();
                        let install_sel_id = plane.id.clone();
                        let login_sel_id = plane.id.clone();
                        let setup_sel_id = plane.id.clone();
                        let auth_badge_sel_id = plane.id.clone();
                        let row = div()
                            .id(("execution-plane-row", idx))
                            .debug_selector(move || {
                                format!("execution-plane-row-{}", row_sel_id.as_str())
                            })
                            .relative()
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_2))
                            .py(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(if is_active {
                                t.surface_active
                            } else {
                                t.elevated
                            })
                            .when_some(caps_tooltip, |row, tip| row.tooltip(studio_tooltip(t, tip)))
                            .when(!is_disabled && !is_active, |row| {
                                row.cursor_pointer().hover(|s| s.bg(t.surface_hover))
                            })
                            .when(
                                is_disabled && !is_active && plane.available && !is_auth_req,
                                |row| row.opacity(0.62),
                            )
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if is_active || is_disabled {
                                    return;
                                }
                                let res = this.bridge.update(cx, |b, cx| {
                                    b.set_session_plane_with_cx(target_id.clone(), cx)
                                });
                                match res {
                                    Ok(()) => {
                                        this.plane_switch_error = None;
                                        this.set_active_popover(None, cx.reduce_motion());
                                    }
                                    Err(err) => {
                                        this.plane_switch_error = Some(err.message);
                                    }
                                }
                                cx.notify();
                            }))
                            .when(cfg!(test) && is_skarn_native, |el| {
                                #[cfg(test)]
                                {
                                    el.child(
                                        gpui::canvas(
                                            move |b, _, _| {
                                                native_row_sink.borrow_mut().skarn_native_row =
                                                    Some(b);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full(),
                                    )
                                }
                                #[cfg(not(test))]
                                {
                                    el
                                }
                            })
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
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_2))
                                            .min_w_0()
                                            .flex_1()
                                            .child(
                                                div()
                                                    .w(px(BRAND_MD))
                                                    .h(px(BRAND_MD))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(render_brand_icon(
                                                        brand_for_plane(plane.kind),
                                                        BRAND_SM,
                                                        is_dark,
                                                    )),
                                            )
                                            .child({
                                                let lbl_el = div()
                                                    .relative()
                                                    .flex_shrink_0()
                                                    .text_size(px(TYPE_META))
                                                    .font_weight(if is_active {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(if is_active {
                                                        t.ink_bright
                                                    } else if plane.available {
                                                        t.ink_primary
                                                    } else {
                                                        t.ink_muted
                                                    })
                                                    .child(plane_label);
                                                #[cfg(test)]
                                                let lbl_el = if is_skarn_native {
                                                    lbl_el.child(
                                                        gpui::canvas(
                                                            move |b, _, _| {
                                                                native_label_sink
                                                                    .borrow_mut()
                                                                    .skarn_native_label = Some(b);
                                                            },
                                                            |_, _, _, _| {},
                                                        )
                                                        .absolute()
                                                        .inset_0()
                                                        .size_full(),
                                                    )
                                                } else {
                                                    lbl_el
                                                };
                                                lbl_el
                                            })
                                            .when_some(inline_installed_tag, |name_row, ver| {
                                                name_row.child(
                                                    mono_metric(TYPE_BADGE, t.ink_muted)
                                                        .flex_shrink_0()
                                                        .child(ver),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .flex_shrink_0()
                                            .when(is_active, |r| {
                                                r.child(icon(StudioIcon::Check, ICON_SM, t.pyrite))
                                            })
                                            .when(!plane.available && !is_installing, |r| {
                                                let target = install_id.clone();
                                                r.child(
                                        div()
                                            .id((
                                                "execution-plane-install-btn",
                                                idx,
                                            ))
                                            .debug_selector(move || {
                                                format!(
                                                    "execution-plane-install-btn-{}",
                                                    install_sel_id.as_str()
                                                )
                                            })
                                            .px(px(SPACE_2))
                                            .py(px(SPACE_HALF))
                                            .rounded(px(RADIUS_2))
                                            .bg(if ws_local_only {
                                                t.surface
                                            } else {
                                                t.pyrite
                                            })
                                            .text_size(px(TYPE_BADGE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if ws_local_only {
                                                t.ink_disabled
                                            } else {
                                                t.pyrite_ink
                                            })
                                            .when(!ws_local_only, |b| {
                                                b.cursor_pointer()
                                                    .hover(|s| s.opacity(0.9))
                                            })
                                            .when(ws_local_only, |b| {
                                                b.opacity(0.6)
                                            })
                                            .tooltip(studio_tooltip(
                                                t,
                                                if ws_local_only {
                                                    "Disabled in Local-only privacy mode"
                                                } else {
                                                    "One-click install into your configured folder"
                                                },
                                            ))
                                            .on_click(cx.listener(
                                                move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    if ws_local_only {
                                                        return;
                                                    }
                                                    let pid = target.clone();
                                                    this.bridge.update(
                                                        cx,
                                                        |b, cx| {
                                                            let dir = b
                                                                .plane_install_root()
                                                                .map(str::to_owned);
                                                            let _ = b.install_plane_cli_with_cx(
                                                                pid, dir, cx,
                                                            );
                                                        },
                                                    );
                                                    cx.notify();
                                                },
                                            ))
                                            .child("Install"),
                                    )
                                            })
                                            .when(is_installing, |r| {
                                                r.child(
                                                    div()
                                                        .px(px(SPACE_2))
                                                        .py(px(SPACE_HALF))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(SPACE_1))
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(t.pyrite)
                                                        .child(spinner_icon(
                                                            SharedString::from(format!(
                                                                "execution-plane-install-spin-{idx}"
                                                            )),
                                                            ICON_XS,
                                                            t.pyrite,
                                                            true,
                                                            cx.reduce_motion(),
                                                        ))
                                                        .child("Installing…"),
                                                )
                                            })
                                            .when(plane.available && is_auth_req, |r| {
                                                let target = login_id.clone();
                                                r.child(
                                                div()
                                                    .id(("execution-plane-login-btn", idx))
                                                    .debug_selector(move || {
                                                        format!(
                                                            "execution-plane-login-btn-{}",
                                                            login_sel_id.as_str()
                                                        )
                                                    })
                                                    .px(px(SPACE_2))
                                                    .py(px(SPACE_HALF))
                                                    .rounded(px(RADIUS_2))
                                                    .bg(if ws_local_only {
                                                        t.surface
                                                    } else {
                                                        t.pyrite
                                                    })
                                                    .text_size(px(TYPE_BADGE))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if ws_local_only {
                                                        t.ink_disabled
                                                    } else {
                                                        t.pyrite_ink
                                                    })
                                                    .when(!ws_local_only, |b| {
                                                        b.cursor_pointer().hover(|s| s.opacity(0.9))
                                                    })
                                                    .when(ws_local_only, |b| b.opacity(0.6))
                                                    .tooltip(studio_tooltip(
                                                        t,
                                                        if ws_local_only {
                                                            "Disabled in Local-only privacy mode"
                                                        } else if plane.kind
                                                            == PlaneKind::AntigravityAcp
                                                        {
                                                            "Start sign-in flow in Settings"
                                                        } else {
                                                            "Open browser sign-in flow in Terminal"
                                                        },
                                                    ))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        if ws_local_only {
                                                            return;
                                                        }
                                                        let pid = target.clone();
                                                        this.set_active_popover(
                                                            None,
                                                            cx.reduce_motion(),
                                                        );
                                                        this.bridge.update(cx, |b, cx| {
                                                            let _ =
                                                                b.login_plane_cli_with_cx(pid, cx);
                                                        });
                                                        cx.notify();
                                                    }))
                                                    .child("Sign in"),
                                            )
                                            })
                                            .when(!plane.available || is_auth_req, |r| {
                                                let setup_target = setup_id.clone();
                                                r.child(
                                                    div()
                                                        .id(("execution-plane-setup-btn", idx))
                                                        .debug_selector(move || {
                                                            format!(
                                                                "execution-plane-setup-btn-{}",
                                                                setup_sel_id.as_str()
                                                            )
                                                        })
                                                        .px(px(SPACE_2))
                                                        .py(px(SPACE_HALF))
                                                        .rounded(px(RADIUS_2))
                                                        .text_size(px(TYPE_BADGE))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(t.pyrite)
                                                        .cursor_pointer()
                                                        .hover(|s| s.bg(t.surface_hover))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                this.set_active_popover(
                                                                    None,
                                                                    cx.reduce_motion(),
                                                                );
                                                                let pid = setup_target.clone();
                                                                this.bridge.update(cx, |b, cx| {
                                                                    b.open_settings_for_plane(
                                                                        pid, cx,
                                                                    );
                                                                });
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child("Set up →"),
                                                )
                                            }),
                                    ),
                            )
                            .when(is_auth_req, |r| {
                                r.child(
                                    div()
                                        .debug_selector(move || {
                                            format!(
                                                "execution-plane-auth-required-{}",
                                                auth_badge_sel_id.as_str()
                                            )
                                        })
                                        .pl(px(BRAND_MD + SPACE_2))
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.warn)
                                        .child("Sign-in required"),
                                )
                            })
                            .when(plane.available && !is_active && is_streaming, |r| {
                                r.child(
                                    div()
                                        .pl(px(BRAND_MD + SPACE_2))
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.warn)
                                        .child("Wait for turn to finish"),
                                )
                            });
                        row.when_some(update_info, |row, info| {
                            let delta = format_plane_version_delta(&info);
                            match info.state {
                                PlaneUpdateState::UpdateAvailable => {
                                    let note = info.message.clone();
                                    let show_btn = info.can_self_update;
                                    let btn_disabled = plane_busy_streaming || ws_local_only;
                                    let pid_for_btn = update_id.clone();
                                    row.child(
                                        div()
                                            .pl(px(SPACE_4))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(SPACE_2))
                                            .child(
                                                mono_label(TYPE_BADGE, t.pyrite.alpha(0.9))
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(match (delta, btn_disabled) {
                                                        (Some(d), true) => {
                                                            format!("{d} · Wait for turn to finish")
                                                        }
                                                        (Some(d), false) => d,
                                                        (None, true) => {
                                                            "Wait for turn to finish".to_owned()
                                                        }
                                                        (None, false) => {
                                                            "Update available".to_owned()
                                                        }
                                                    }),
                                            )
                                            .when(show_btn, |line| {
                                                line.child(
                                                    div()
                                                        .id(("execution-plane-update-btn", idx))
                                                        .px(px(SPACE_2))
                                                        .py(px(SPACE_HALF))
                                                        .rounded(px(RADIUS_2))
                                                        .bg(t.surface)
                                                        .border_1()
                                                        .border_color(if btn_disabled {
                                                            t.grid_minor
                                                        } else {
                                                            t.pyrite.alpha(0.65)
                                                        })
                                                        .flex_shrink_0()
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_BADGE))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(if btn_disabled {
                                                            t.ink_disabled
                                                        } else {
                                                            t.pyrite
                                                        })
                                                        .when(!btn_disabled, |btn| {
                                                            btn.cursor_pointer().hover(|s| {
                                                                s.bg(t.surface_hover)
                                                                    .border_color(t.pyrite)
                                                            })
                                                        })
                                                        .when(btn_disabled, |btn| btn.opacity(0.55))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                if btn_disabled {
                                                                    return;
                                                                }
                                                                let res = this.bridge.update(
                                                                    cx,
                                                                    |b, cx| {
                                                                        b.update_plane_cli_with_cx(
                                                                            pid_for_btn.clone(),
                                                                            cx,
                                                                        )
                                                                    },
                                                                );
                                                                if let Err(err) = res {
                                                                    this.plane_switch_error =
                                                                        Some(err.message);
                                                                } else {
                                                                    this.plane_switch_error = None;
                                                                }
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child("Update"),
                                                )
                                            }),
                                    )
                                    .when_some(
                                        note,
                                        |r, msg| {
                                            r.child(
                                                div()
                                                    .pl(px(SPACE_4))
                                                    .min_w_0()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(t.ink_muted)
                                                    .child(msg),
                                            )
                                        },
                                    )
                                }
                                PlaneUpdateState::Updating => row.child(
                                    mono_label(TYPE_BADGE, t.pyrite.alpha(0.9))
                                        .w_full()
                                        .min_w_0()
                                        .pl(px(SPACE_4))
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .child(delta.unwrap_or_default()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .child(spinner_icon(
                                                    "execution-plane-updating-spin",
                                                    ICON_XS,
                                                    t.pyrite,
                                                    true,
                                                    cx.reduce_motion(),
                                                ))
                                                .child("Updating…"),
                                        ),
                                ),
                                PlaneUpdateState::Updated => row.child(
                                    mono_label(TYPE_BADGE, t.ok).pl(px(SPACE_4)).child(
                                        info.message
                                            .clone()
                                            .unwrap_or_else(|| "Updated".to_owned()),
                                    ),
                                ),
                                PlaneUpdateState::ManualRequired => {
                                    let hint = info.message.clone();
                                    let cmd = info.manual_command.clone();
                                    row.when_some(delta, |r, d| {
                                        r.child(
                                            mono_label(TYPE_BADGE, t.pyrite.alpha(0.85))
                                                .pl(px(SPACE_4))
                                                .child(d),
                                        )
                                    })
                                    .when_some(hint, |r, msg| {
                                        r.child(
                                            div()
                                                .pl(px(SPACE_4))
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child(msg),
                                        )
                                    })
                                    .when_some(cmd, |r, c| {
                                        r.child(
                                            div()
                                                .pl(px(SPACE_4))
                                                .min_w_0()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_secondary)
                                                .child(c),
                                        )
                                    })
                                }
                                PlaneUpdateState::Failed => {
                                    let msg = info
                                        .message
                                        .clone()
                                        .unwrap_or_else(|| "Update failed".to_owned());
                                    let can_retry = info.can_self_update;
                                    let btn_disabled = plane_busy_streaming;
                                    let pid_for_btn = update_id.clone();
                                    row.child(
                                        div()
                                            .pl(px(SPACE_4))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(SPACE_2))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(t.err)
                                                    .child(msg),
                                            )
                                            .when(can_retry, |line| {
                                                line.child(
                                                    div()
                                                        .id((
                                                            "execution-plane-retry-update-btn",
                                                            idx,
                                                        ))
                                                        .px(px(SPACE_2))
                                                        .py(px(SPACE_HALF))
                                                        .rounded(px(RADIUS_2))
                                                        .bg(t.surface)
                                                        .border_1()
                                                        .border_color(t.grid_minor)
                                                        .flex_shrink_0()
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(if btn_disabled {
                                                            t.ink_disabled
                                                        } else {
                                                            t.ink_secondary
                                                        })
                                                        .when(!btn_disabled, |btn| {
                                                            btn.cursor_pointer().hover(|s| {
                                                                s.bg(t.surface_hover)
                                                                    .border_color(t.grid_major)
                                                            })
                                                        })
                                                        .when(btn_disabled, |btn| btn.opacity(0.55))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                if btn_disabled {
                                                                    return;
                                                                }
                                                                let res = this.bridge.update(
                                                                    cx,
                                                                    |b, cx| {
                                                                        b.update_plane_cli_with_cx(
                                                                            pid_for_btn.clone(),
                                                                            cx,
                                                                        )
                                                                    },
                                                                );
                                                                if let Err(err) = res {
                                                                    this.plane_switch_error =
                                                                        Some(err.message);
                                                                } else {
                                                                    this.plane_switch_error = None;
                                                                }
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child("Retry"),
                                                )
                                            }),
                                    )
                                }
                                PlaneUpdateState::Unknown
                                | PlaneUpdateState::Checking
                                | PlaneUpdateState::UpToDate => row,
                            }
                        })
                    }),
            )
            .when_some(plane_err, |col, msg| {
                col.child(
                    div()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .text_size(px(TYPE_BADGE))
                        .text_color(t.err)
                        .child(msg),
                )
            })
    }
}
