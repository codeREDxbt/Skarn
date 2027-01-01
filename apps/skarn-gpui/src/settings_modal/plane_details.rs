use super::coding_planes::PlaneCardState;
use super::*;

pub(super) struct PlaneDetails {
    pub(super) pid_save: PlaneId,
    pub(super) pid_clear: PlaneId,
    pub(super) pid_browse: PlaneId,
    pub(super) live_model_count: usize,
    pub(super) is_models_refreshing: bool,
    pub(super) refresh_status_line: Option<String>,
    pub(super) uninstall_confirm: Option<Result<String, String>>,
    pub(super) has_override: bool,
    pub(super) path_input: Option<Entity<StudioTextInput>>,
    pub(super) path_input_for_save: Option<Entity<StudioTextInput>>,
    pub(super) path_input_for_clear: Option<Entity<StudioTextInput>>,
    pub(super) path_input_for_browse: Option<Entity<StudioTextInput>>,
}

impl SettingsModalView {
    pub(super) fn append_plane_details(
        &self,
        col: gpui::Stateful<gpui::Div>,
        state: &PlaneCardState<'_>,
        details: PlaneDetails,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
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
        let PlaneDetails {
            pid_save,
            pid_clear,
            pid_browse,
            live_model_count,
            is_models_refreshing,
            refresh_status_line,
            uninstall_confirm,
            has_override,
            path_input,
            path_input_for_save,
            path_input_for_clear,
            path_input_for_browse,
        } = details;

        let pid_reauth = pid.clone();
        let pid_refresh_models = pid.clone();
        let pid_uninstall_open = pid.clone();
        let pid_uninstall_confirm = pid.clone();
        let pid_uninstall_cancel = pid.clone();
        let reauth_label = auth_action_label;
        let refresh_status_color = refresh_status_line.as_deref().map(|msg| {
            let lower = msg.to_ascii_lowercase();
            if is_models_refreshing {
                t.pyrite
            } else if lower.contains("timed out")
                || lower.contains("failed")
                || lower.contains("error")
                || lower.contains("no models")
            {
                t.err
            } else if lower.contains("sign-in") {
                t.warn
            } else if lower.starts_with("loaded") {
                t.ok
            } else {
                t.ink_secondary
            }
        });
        col.when(is_installed, |c| {
            #[cfg(test)]
            record_probe_label(
                &self.bounds_capture,
                format!("settings-plane-reauth-{}", pid.as_str()),
                reauth_label,
            );
            c.child(
                div()
                    .w_full()
                    .min_w_0()
                    .pt(px(SPACE_2))
                    .border_t_1()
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
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .text_size(px(TYPE_BADGE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_muted)
                                            .child("ACCOUNT & MODELS"),
                                    )
                                    .when(live_model_count > 0, |row| {
                                        row.child(
                                            mono_label(TYPE_BADGE, t.ink_secondary)
                                                .child(format!(
                                                    "{live_model_count} models"
                                                )),
                                        )
                                    })
                                    .when(is_antigravity, |row| {
                                        row.child(
                                            div()
                                                .id("settings-plane-isolated-profile-note")
                                                .debug_selector(|| {
                                                    "settings-plane-isolated-profile-note"
                                                        .to_owned()
                                                })
                                                .max_w_full()
                                                .min_w_0()
                                                .truncate()
                                                .px(px(SPACE_2))
                                                .py(px(SPACE_HALF))
                                                .rounded(px(RADIUS_PILL))
                                                .bg(t.well)
                                                .border_1()
                                                .border_color(t.grid_minor)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .tooltip(studio_tooltip(
                                                    t,
                                                    "Uses Skarn's isolated Antigravity profile so signing in or switching accounts won't affect Antigravity Desktop.",
                                                ))
                                                .child("Isolated Skarn profile"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .max_w_full()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .debug_selector({
                                                let id = pid.as_str().to_owned();
                                                move || {
                                                    format!(
                                                        "settings-plane-reauth-{id}"
                                                    )
                                                }
                                            })
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "settings-plane-reauth-{}",
                                                        pid.as_str()
                                                    )),
                                                    reauth_label,
                                                    t,
                                                    ButtonVariant::Hairline,
                                                    Some(if is_antigravity {
                                                        StudioIcon::Globe
                                                    } else {
                                                        StudioIcon::Terminal
                                                    }),
                                                    local_only
                                                        || is_login_pending
                                                        || is_agy_login_active,
                                                )
                                                .h(px(CONTROL_H_SM))
                                                .px(px(SPACE_2))
                                                .text_size(px(TYPE_META))
                                                .tooltip(studio_tooltip(
                                                    t,
                                                    if local_only {
                                                        "Disabled in Local-only privacy mode"
                                                    } else if is_agy_login_active {
                                                        "Finish or cancel the sign-in flow above"
                                                    } else if is_login_pending {
                                                        "Sign-in already open in Terminal"
                                                    } else if is_antigravity
                                                        && is_authenticated
                                                    {
                                                        "Switch account inside Skarn's isolated Antigravity profile"
                                                    } else if is_antigravity {
                                                        "Sign in inside Skarn's isolated Antigravity profile"
                                                    } else if is_authenticated {
                                                        "Switch account in Terminal"
                                                    } else {
                                                        "Sign in in Terminal"
                                                    },
                                                ))
                                                .on_click(cx.listener(
                                                    move |this, _, _, cx| {
                                                        if local_only
                                                            || is_login_pending
                                                            || is_agy_login_active
                                                        {
                                                            return;
                                                        }
                                                        let target = pid_reauth.clone();
                                                        let bridge =
                                                            this.bridge.clone();
                                                        cx.defer(move |cx| {
                                                            let _ = bridge.update(
                                                                cx,
                                                                |b, cx| {
                                                                    b.login_plane_cli_with_cx(
                                                                        target, cx,
                                                                    )
                                                                },
                                                            );
                                                        });
                                                    },
                                                )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .debug_selector({
                                                let id = pid.as_str().to_owned();
                                                move || {
                                                    format!(
                                                        "settings-plane-refresh-models-{id}"
                                                    )
                                                }
                                            })
                                            .child(
                                                if is_models_refreshing {
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "settings-plane-refresh-models-{}",
                                                            pid.as_str()
                                                        )))
                                                        .h(px(CONTROL_H_SM))
                                                        .px(px(SPACE_2))
                                                        .rounded(px(RADIUS_SM))
                                                        .bg(t.surface)
                                                        .border_1()
                                                        .border_color(t.grid_minor)
                                                        .opacity(0.8)
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(SPACE_1))
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_META))
                                                        .text_color(t.pyrite)
                                                        .child(spinner_icon(
                                                            SharedString::from(format!(
                                                                "settings-plane-refresh-spin-{}",
                                                                pid.as_str()
                                                            )),
                                                            ICON_XS,
                                                            t.pyrite,
                                                            true,
                                                            cx.reduce_motion(),
                                                        ))
                                                        .child("Refreshing…")
                                                        .into_any_element()
                                                } else {
                                                    StudioButton::new(
                                                        SharedString::from(format!(
                                                            "settings-plane-refresh-models-{}",
                                                            pid.as_str()
                                                        )),
                                                        "Refresh models",
                                                        t,
                                                        ButtonVariant::Hairline,
                                                        Some(StudioIcon::Refresh),
                                                        false,
                                                    )
                                                    .h(px(CONTROL_H_SM))
                                                    .px(px(SPACE_2))
                                                    .text_size(px(TYPE_META))
                                                    .tooltip(studio_tooltip(
                                                        t,
                                                        "Re-check login state & live models off-thread",
                                                    ))
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            let target =
                                                                pid_refresh_models
                                                                    .clone();
                                                            let bridge =
                                                                this.bridge.clone();
                                                            cx.defer(move |cx| {
                                                                let _ = bridge.update(
                                                                    cx,
                                                                    |b, cx| {
                                                                        b.refresh_plane_models_with_cx(
                                                                            Some(target),
                                                                            cx,
                                                                        )
                                                                    },
                                                                );
                                                            });
                                                        },
                                                    ))
                                                    .into_any_element()
                                                },
                                            ),
                                    ),
                            ),
                    )
                    .when_some(
                        refresh_status_line.zip(refresh_status_color),
                        |box_el, (status_msg, color)| {
                            box_el.child(
                                mono_label(TYPE_BADGE, color)
                                    .debug_selector({
                                        let id = pid.as_str().to_owned();
                                        move || {
                                            format!(
                                                "settings-plane-refresh-status-{id}"
                                            )
                                        }
                                    })
                                    .w_full()
                                    .min_w_0()
                                    .child(status_msg),
                            )
                        },
                    ),
            )
        })
        .child(
            div()
                .w_full()
                .min_w_0()
                .pt(px(SPACE_2))
                .border_t_1()
                .border_color(t.grid_minor)
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .text_size(px(TYPE_BADGE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_muted)
                        .child("BINARY PATH OVERRIDE (OPTIONAL)"),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(SPACE_1))
                        .when_some(path_input, |row, inp| {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w(px(160.0))
                                    .overflow_hidden()
                                    .child(inp),
                            )
                        })
                        .child(
                            StudioButton::new(
                                SharedString::from(format!(
                                    "settings-plane-browse-path-{}",
                                    pid.as_str()
                                )),
                                "Browse…",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Folder),
                                false,
                            )
                            .h(px(CONTROL_H_SM))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let rx = cx.prompt_for_paths(PathPromptOptions {
                                    files: true,
                                    directories: false,
                                    multiple: false,
                                    prompt: Some("Select CLI Binary".into()),
                                });
                                let target = pid_browse.clone();
                                let inp_opt = path_input_for_browse.clone();
                                let bridge = this.bridge.clone();
                                cx.spawn(async move |_, cx: &mut AsyncApp| {
                                    if let Ok(Ok(Some(paths))) = rx.await {
                                        if let Some(path) = paths.into_iter().next() {
                                            let clean = skarn_fs::display_path(&path);
                                            if let Some(inp) = inp_opt {
                                                let clean_val = clean.clone();
                                                inp.update(cx, |i, cx| {
                                                    i.set_value(clean_val, cx)
                                                });
                                            }
                                            let _ = bridge.update(cx, |b, cx| {
                                                b.save_plane_binary_override(
                                                    target,
                                                    Some(clean),
                                                    cx,
                                                )
                                            });
                                        }
                                    }
                                })
                                .detach();
                            })),
                        )
                        .child(
                            StudioButton::new(
                                SharedString::from(format!(
                                    "settings-plane-save-path-{}",
                                    pid.as_str()
                                )),
                                "Save",
                                t,
                                ButtonVariant::Accent,
                                None,
                                false,
                            )
                            .h(px(CONTROL_H_SM))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let val = path_input_for_save
                                    .as_ref()
                                    .map(|inp| inp.read(cx).value().to_string());
                                let target = pid_save.clone();
                                let _ = this.bridge.update(cx, |b, cx| {
                                    b.save_plane_binary_override(target, val, cx)
                                });
                            })),
                        )
                        .child(
                            StudioButton::new(
                                SharedString::from(format!(
                                    "settings-plane-clear-path-{}",
                                    pid.as_str()
                                )),
                                "Clear",
                                t,
                                ButtonVariant::Hairline,
                                None,
                                !has_override,
                            )
                            .h(px(CONTROL_H_SM))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ref inp) = path_input_for_clear {
                                    inp.update(cx, |i, cx| i.set_value("", cx));
                                }
                                let target = pid_clear.clone();
                                let _ = this.bridge.update(cx, |b, cx| {
                                    b.save_plane_binary_override(target, None, cx)
                                });
                            })),
                        ),
                ),
        )
        .when(is_installed && !is_installing && !is_uninstalling, |col| {
            col.child(
                div()
                    .w_full()
                    .min_w_0()
                    .pt(px(SPACE_2))
                    .border_t_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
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
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_muted)
                                    .child("UNINSTALL"),
                            )
                            .when(uninstall_confirm.is_none(), |row| {
                                row.child(
                                    div()
                                        .debug_selector({
                                            let id = pid.as_str().to_owned();
                                            move || {
                                                format!("settings-plane-uninstall-{id}")
                                            }
                                        })
                                        .child(
                                            StudioButton::new(
                                                SharedString::from(format!(
                                                    "settings-plane-uninstall-{}",
                                                    pid.as_str()
                                                )),
                                                "Uninstall",
                                                t,
                                                ButtonVariant::Ghost,
                                                Some(StudioIcon::Trash),
                                                is_streaming,
                                            )
                                            .h(px(CONTROL_H_SM))
                                            .px(px(SPACE_2))
                                            .text_size(px(TYPE_META))
                                            .text_color(if is_streaming {
                                                t.ink_disabled
                                            } else {
                                                t.err
                                            })
                                            .tooltip(studio_tooltip(
                                                t,
                                                if is_streaming {
                                                    "Wait for active turn to finish before uninstalling"
                                                } else {
                                                    "Remove this local CLI installation"
                                                },
                                            ))
                                            .on_click(cx.listener(
                                                move |this, _, _, cx| {
                                                    if is_streaming {
                                                        return;
                                                    }
                                                    let preview = this.bridge.read_with(
                                                        cx,
                                                        |b, _| {
                                                            b.preview_plane_uninstall(
                                                                &pid_uninstall_open,
                                                            )
                                                        },
                                                    );
                                                    this.confirm_uninstall_targets
                                                        .insert(
                                                            pid_uninstall_open.clone(),
                                                            preview,
                                                        );
                                                    cx.notify();
                                                },
                                            )),
                                        ),
                                )
                            }),
                    )
                    .when_some(uninstall_confirm, |box_el, target_res| {
                        match target_res {
                            Ok(target_label) => box_el.child(
                                div()
                                    .debug_selector({
                                        let id = pid.as_str().to_owned();
                                        move || {
                                            format!(
                                                "settings-plane-uninstall-confirm-strip-{id}"
                                            )
                                        }
                                    })
                                    .w_full()
                                    .min_w_0()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_2))
                                    .rounded(px(concentric_radius(RADIUS_SM, SPACE_1)))
                                    .bg(t.err_well)
                                    .border_1()
                                    .border_color(t.err.alpha(0.4))
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        mono_label(TYPE_BADGE, t.err)
                                            .flex_1()
                                            .min_w(px(160.0))
                                            .child(format!("Remove {target_label}?")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "settings-plane-uninstall-confirm-{}",
                                                        pid.as_str()
                                                    )),
                                                    "Confirm uninstall",
                                                    t,
                                                    ButtonVariant::Danger,
                                                    None,
                                                    false,
                                                )
                                                .h(px(CONTROL_H_XS))
                                                .px(px(SPACE_2))
                                                .text_size(px(TYPE_META))
                                                .on_click(cx.listener(
                                                    move |this, _, _, cx| {
                                                        this.confirm_uninstall_targets
                                                            .remove(
                                                                &pid_uninstall_confirm,
                                                            );
                                                        let target =
                                                            pid_uninstall_confirm
                                                                .clone();
                                                        let bridge =
                                                            this.bridge.clone();
                                                        cx.defer(move |cx| {
                                                            let _ = bridge.update(
                                                                cx,
                                                                |b, cx| {
                                                                    b.uninstall_plane_cli_with_cx(
                                                                        target, cx,
                                                                    )
                                                                },
                                                            );
                                                        });
                                                        cx.notify();
                                                    },
                                                )),
                                            )
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "settings-plane-uninstall-cancel-{}",
                                                        pid.as_str()
                                                    )),
                                                    "Cancel",
                                                    t,
                                                    ButtonVariant::Ghost,
                                                    None,
                                                    false,
                                                )
                                                .h(px(CONTROL_H_XS))
                                                .px(px(SPACE_2))
                                                .text_size(px(TYPE_META))
                                                .on_click(cx.listener(
                                                    move |this, _, _, cx| {
                                                        this.confirm_uninstall_targets
                                                            .remove(
                                                                &pid_uninstall_cancel,
                                                            );
                                                        cx.notify();
                                                    },
                                                )),
                                            ),
                                    ),
                            ),
                            Err(refusal_msg) => box_el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .rounded(px(concentric_radius(RADIUS_SM, SPACE_1)))
                                    .bg(t.err_well)
                                    .border_1()
                                    .border_color(t.err.alpha(0.35))
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(160.0))
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.err)
                                            .child(refusal_msg),
                                    )
                                    .child(
                                        StudioButton::new(
                                            SharedString::from(format!(
                                                "settings-plane-uninstall-dismiss-{}",
                                                pid.as_str()
                                            )),
                                            "Dismiss",
                                            t,
                                            ButtonVariant::Ghost,
                                            None,
                                            false,
                                        )
                                        .h(px(CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(cx.listener(
                                            move |this, _, _, cx| {
                                                this.confirm_uninstall_targets
                                                    .remove(&pid_uninstall_cancel);
                                                cx.notify();
                                            },
                                        )),
                                    ),
                            ),
                        }
                    }),
            )
        })
    }
}
