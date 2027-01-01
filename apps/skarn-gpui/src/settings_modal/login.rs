use super::*;

impl SettingsModalView {
    pub(super) fn clear_antigravity_login_input(&mut self, cx: &mut Context<Self>) {
        if !self
            .antigravity_login_code_input
            .read(cx)
            .value()
            .is_empty()
        {
            self.antigravity_login_code_input
                .update(cx, |inp, cx| inp.set_value("", cx));
        }
        self.antigravity_login_code_empty = true;
        self.antigravity_login_validation_err = None;
    }

    pub(super) fn submit_antigravity_login_code(&mut self, cx: &mut Context<Self>) {
        let flow = self.bridge.read_with(cx, |b, _| {
            b.merged_plane(&PlaneId::antigravity_acp())
                .map(|m| m.login_flow)
                .unwrap_or_default()
        });
        if !matches!(flow, PlaneLoginFlowState::AwaitingCode { .. }) {
            return;
        }
        let code = self
            .antigravity_login_code_input
            .read(cx)
            .value()
            .to_string();
        if code.trim().is_empty() {
            self.clear_antigravity_login_input(cx);
            self.antigravity_login_validation_err =
                Some("Paste the authorization code or redirect URL first.".to_owned());
            cx.notify();
            return;
        }
        // Clear the input buffer immediately after submit; never log or persist `code`.
        self.clear_antigravity_login_input(cx);
        let res = self.bridge.update(cx, |b, cx| {
            b.submit_plane_login_code_with_cx(PlaneId::antigravity_acp(), code, cx)
        });
        if let Err(err) = res {
            self.antigravity_login_validation_err = Some(err.message);
        }
        cx.notify();
    }

    pub(super) fn cancel_antigravity_login(&mut self, cx: &mut Context<Self>) {
        self.clear_antigravity_login_input(cx);
        let _ = self.bridge.update(cx, |b, cx| {
            b.cancel_plane_login_with_cx(PlaneId::antigravity_acp(), cx)
        });
        cx.notify();
    }

    fn retry_antigravity_login(&mut self, cx: &mut Context<Self>) {
        self.clear_antigravity_login_input(cx);
        self.expanded_planes.insert(PlaneId::antigravity_acp());
        let _ = self.bridge.update(cx, |b, cx| {
            b.login_plane_cli_with_cx(PlaneId::antigravity_acp(), cx)
        });
        cx.notify();
    }

    pub(super) fn render_antigravity_login_strip(
        &mut self,
        flow: &PlaneLoginFlowState,
        local_only: bool,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let inner_radius = concentric_radius(RADIUS_SM, SPACE_1);

        match flow {
            PlaneLoginFlowState::Idle => div().into_any_element(),
            PlaneLoginFlowState::Starting { .. } => div()
                .debug_selector(|| "settings-agy-login-strip".to_owned())
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id("settings-agy-login-starting")
                        .debug_selector(|| "settings-agy-login-starting".to_owned())
                        .w_full()
                        .min_w_0()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded(px(inner_radius))
                        .bg(t.well)
                        .border_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(160.0))
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(spinner_icon(
                                    "settings-agy-login-starting-spin",
                                    ICON_XS,
                                    t.pyrite,
                                    true,
                                    cx.reduce_motion(),
                                ))
                                .child(
                                    div()
                                        .text_size(px(TYPE_UI))
                                        .text_color(t.ink_secondary)
                                        .child("Starting Antigravity sign-in…"),
                                ),
                        )
                        .child(
                            StudioButton::new(
                                "settings-agy-login-cancel-btn",
                                "Cancel",
                                t,
                                ButtonVariant::Ghost,
                                None,
                                false,
                            )
                            .debug_selector(|| "settings-agy-login-cancel-btn".to_owned())
                            .h(px(CONTROL_H_XS))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_antigravity_login(cx);
                            })),
                        ),
                )
                .into_any_element(),
            PlaneLoginFlowState::AwaitingCode { auth_url, message } => {
                let url_for_open = auth_url.clone();
                let runtime_err = {
                    let lower = message.to_ascii_lowercase();
                    (lower.contains("first")
                        || lower.contains("empty")
                        || lower.contains("invalid"))
                    .then(|| message.clone())
                };
                let validation_err = self
                    .antigravity_login_validation_err
                    .clone()
                    .or(runtime_err);
                let connect_disabled = self.antigravity_login_code_empty || local_only;
                div()
                    .debug_selector(|| "settings-agy-login-strip".to_owned())
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .id("settings-agy-login-awaiting")
                            .debug_selector(|| "settings-agy-login-awaiting".to_owned())
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .rounded(px(inner_radius))
                            .bg(t.well)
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
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(160.0))
                                            .text_size(px(TYPE_UI))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.ink_primary)
                                            .child("Paste authorization code or redirect URL"),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-open-btn",
                                            "Open login page",
                                            t,
                                            ButtonVariant::Ghost,
                                            Some(StudioIcon::PopOut),
                                            auth_url.trim().is_empty(),
                                        )
                                        .debug_selector(|| "settings-agy-login-open-btn".to_owned())
                                        .h(px(CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                let url = url_for_open.clone();
                                                cx.defer(move |cx| {
                                                    cx.open_url(&url);
                                                });
                                            }),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .debug_selector(|| {
                                                "settings-agy-login-input-wrap".to_owned()
                                            })
                                            .flex_1()
                                            .min_w(px(180.0))
                                            .overflow_hidden()
                                            .child(self.antigravity_login_code_input.clone()),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-connect-btn",
                                            "Connect",
                                            t,
                                            ButtonVariant::Accent,
                                            None,
                                            connect_disabled,
                                        )
                                        .debug_selector(|| {
                                            "settings-agy-login-connect-btn".to_owned()
                                        })
                                        .h(px(CONTROL_H_SM))
                                        .px(px(SPACE_3))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if this.antigravity_login_code_empty || local_only {
                                                    return;
                                                }
                                                this.submit_antigravity_login_code(cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-cancel-btn",
                                            "Cancel",
                                            t,
                                            ButtonVariant::Ghost,
                                            None,
                                            false,
                                        )
                                        .debug_selector(|| {
                                            "settings-agy-login-cancel-btn".to_owned()
                                        })
                                        .h(px(CONTROL_H_SM))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.cancel_antigravity_login(cx);
                                            }),
                                        ),
                                    ),
                            )
                            .when_some(validation_err, |col, err_msg| {
                                col.child(
                                    div()
                                        .debug_selector(|| {
                                            "settings-agy-login-validation-error".to_owned()
                                        })
                                        .w_full()
                                        .min_w_0()
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.err)
                                        .child(err_msg),
                                )
                            }),
                    )
                    .into_any_element()
            }
            PlaneLoginFlowState::Verifying { .. } => div()
                .debug_selector(|| "settings-agy-login-strip".to_owned())
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id("settings-agy-login-verifying")
                        .debug_selector(|| "settings-agy-login-verifying".to_owned())
                        .w_full()
                        .min_w_0()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded(px(inner_radius))
                        .bg(t.well)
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
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(spinner_icon(
                                    "settings-agy-login-verifying-spin",
                                    ICON_XS,
                                    t.pyrite,
                                    true,
                                    cx.reduce_motion(),
                                ))
                                .child(
                                    div()
                                        .text_size(px(TYPE_UI))
                                        .text_color(t.ink_secondary)
                                        .child("Completing sign-in & loading models…"),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(180.0))
                                        .h(px(CONTROL_H_SM))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.surface)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .opacity(0.55)
                                        .flex()
                                        .items_center()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_UI))
                                        .text_color(t.ink_disabled)
                                        .child("Verifying code…"),
                                )
                                .child(
                                    StudioButton::new(
                                        "settings-agy-login-connect-btn",
                                        "Connect",
                                        t,
                                        ButtonVariant::Accent,
                                        None,
                                        true,
                                    )
                                    .h(px(CONTROL_H_SM))
                                    .px(px(SPACE_3))
                                    .text_size(px(TYPE_META)),
                                )
                                .child(
                                    StudioButton::new(
                                        "settings-agy-login-cancel-btn",
                                        "Cancel",
                                        t,
                                        ButtonVariant::Ghost,
                                        None,
                                        true,
                                    )
                                    .h(px(CONTROL_H_SM))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_META)),
                                ),
                        ),
                )
                .into_any_element(),
            PlaneLoginFlowState::Failed { message } => {
                let err_text = if message.trim().is_empty() {
                    "Antigravity sign-in failed.".to_owned()
                } else {
                    message.clone()
                };
                div()
                    .debug_selector(|| "settings-agy-login-strip".to_owned())
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .id("settings-agy-login-failed")
                            .debug_selector(|| "settings-agy-login-failed".to_owned())
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .rounded(px(inner_radius))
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
                                    .text_size(px(TYPE_UI))
                                    .text_color(t.err)
                                    .child(err_text),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-retry-btn",
                                            "Try again",
                                            t,
                                            ButtonVariant::Hairline,
                                            None,
                                            local_only,
                                        )
                                        .debug_selector(|| {
                                            "settings-agy-login-retry-btn".to_owned()
                                        })
                                        .h(px(CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if local_only {
                                                    return;
                                                }
                                                this.retry_antigravity_login(cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "settings-agy-login-dismiss-btn",
                                            "Dismiss",
                                            t,
                                            ButtonVariant::Ghost,
                                            None,
                                            false,
                                        )
                                        .debug_selector(|| {
                                            "settings-agy-login-dismiss-btn".to_owned()
                                        })
                                        .h(px(CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.cancel_antigravity_login(cx);
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
        }
    }
}
