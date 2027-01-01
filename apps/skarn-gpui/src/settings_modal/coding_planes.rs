use super::plane_details::PlaneDetails;
use super::plane_header::PlaneHeader;
use super::*;

pub(super) struct PlaneCardState<'a> {
    pub(super) pid: &'a PlaneId,
    pub(super) is_installed: bool,
    pub(super) is_installing: bool,
    pub(super) is_uninstalling: bool,
    pub(super) is_authenticated: bool,
    pub(super) is_streaming: bool,
    pub(super) is_login_pending: bool,
    pub(super) is_antigravity: bool,
    pub(super) is_agy_login_active: bool,
    pub(super) auth_action_label: &'static str,
    pub(super) local_only: bool,
}

impl SettingsModalView {
    pub(super) fn render_coding_planes_section(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_dark = !t.variant.is_light();
        let (
            planes,
            overrides,
            is_redetecting,
            streaming_set,
            local_only,
            custom_install_root,
            effective_install_root,
        ) = self.bridge.read_with(cx, |b, _| {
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
            (
                coding,
                b.plane_binary_overrides(),
                b.is_plane_redetecting(),
                streaming_set,
                b.local_only,
                b.plane_install_root().map(str::to_owned),
                b.effective_plane_install_root(),
            )
        });

        let has_custom_root = custom_install_root.is_some();
        let install_root_display = effective_install_root
            .clone()
            .unwrap_or_else(|| "Skarn default tools folder".to_owned());
        let install_location_bar = div()
            .id("settings-planes-install-location-bar")
            .debug_selector(|| "settings-planes-install-location-bar".to_string())
            .relative()
            .w_full()
            .min_w_0()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .rounded(px(RADIUS_SM))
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
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("INSTALL LOCATION"),
                    )
                    .child(
                        mono_label(TYPE_BADGE, t.ink_primary)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child({
                                let sep = std::path::MAIN_SEPARATOR;
                                let trimmed = install_root_display
                                    .trim_end_matches(['\\', '/']);
                                if has_custom_root {
                                    format!("{trimmed}{sep}<plane>{sep}")
                                } else {
                                    format!("{install_root_display} (default)")
                                }
                            }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        StudioButton::new(
                            "settings-planes-choose-folder-btn",
                            "Choose Folder…",
                            t,
                            ButtonVariant::Hairline,
                            Some(StudioIcon::Folder),
                            false,
                        )
                        .h(px(CONTROL_H_XS))
                        .px(px(SPACE_2))
                        .text_size(px(TYPE_META))
                        .tooltip(studio_tooltip(
                            t,
                            "Choose the parent folder; each CLI installs into a <plane> subfolder inside it",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                b.prompt_select_plane_install_root(cx);
                            });
                        })),
                    )
                    .child(
                        StudioButton::new(
                            "settings-planes-reset-folder-btn",
                            "Reset",
                            t,
                            ButtonVariant::Ghost,
                            None,
                            !has_custom_root,
                        )
                        .h(px(CONTROL_H_XS))
                        .px(px(SPACE_2))
                        .text_size(px(TYPE_META))
                        .tooltip(studio_tooltip(t, "Reset to Skarn's default tools folder"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.bridge.update(cx, |b, cx| {
                                b.save_plane_install_root(None, cx)
                            });
                        })),
                    ),
            );
        #[cfg(test)]
        let install_location_bar = install_location_bar.child(probe_card(
            self.bounds_capture.clone(),
            "providers.install_location_bar",
        ));

        let redetect_icon = if is_redetecting {
            spinner_icon(
                "settings-planes-redetect-spinner",
                ICON_SM,
                t.ink_disabled,
                true,
                cx.reduce_motion(),
            )
        } else {
            icon(StudioIcon::Refresh, ICON_SM, t.ink_primary).into_any_element()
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
                            .text_size(px(TYPE_HEADING))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child("Coding Planes"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .child(SETTINGS_CODING_PLANES_NOTE),
                    ),
            )
            .child(
                StudioButton::new_with_icon_element(
                    "settings-planes-redetect-btn",
                    if is_redetecting {
                        "Detecting…"
                    } else {
                        "Re-detect"
                    },
                    t,
                    ButtonVariant::Hairline,
                    redetect_icon,
                    is_redetecting,
                )
                .h(px(CONTROL_H_SM))
                .tooltip(studio_tooltip(
                    t,
                    "Re-scan PATH, user-local directories, and configured binary paths",
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this
                        .bridge
                        .update(cx, |b, cx| b.redetect_planes_with_cx(cx));
                })),
            );

        let rows = planes.into_iter().map(|merged| {
            let plane = &merged.descriptor;
            let pid = plane.id.clone();
            let pid_toggle = pid.clone();
            let pid_manual_toggle = pid.clone();
            let pid_err_toggle = pid.clone();
            let pid_save = pid.clone();
            let pid_clear = pid.clone();
            let pid_update = pid.clone();
            let pid_install = pid.clone();
            let pid_login = pid.clone();
            let pid_browse = pid.clone();
            let plane_kind = plane.kind;
            let label = plane_settings_label(plane).to_string();
            let is_installed = merged.is_installed();
            let is_auth_req = merged.is_auth_required();
            let is_authenticated = merged.is_authenticated();
            let live_model_count = plane.models.len();
            let is_streaming = streaming_set.contains(&pid);
            let is_login_pending = merged.login_pending;
            let install_state = merged.install_state.clone();
            let is_installing = matches!(
                install_state,
                Some(PlaneInstallState::Installing { .. })
            );
            let is_uninstalling = matches!(
                install_state,
                Some(PlaneInstallState::Uninstalling { .. })
            );
            let install_failed = match install_state {
                Some(PlaneInstallState::Failed {
                    ref error,
                    ref output_snippet,
                }) => Some((error.clone(), output_snippet.clone())),
                _ => None,
            };
            let is_updating = merged.update_state == PlaneUpdateState::Updating;
            let is_models_refreshing = merged.models_refreshing;
            let refresh_status_line = merged.refresh_status.clone();
            let account_label = plane.account_label.clone();
            let is_antigravity = plane_kind == PlaneKind::AntigravityAcp;
            let login_flow = if is_antigravity {
                merged.login_flow.clone()
            } else {
                PlaneLoginFlowState::Idle
            };
            let is_agy_login_active =
                is_antigravity && !matches!(login_flow, PlaneLoginFlowState::Idle);
            let uninstall_confirm = self.confirm_uninstall_targets.get(&pid).cloned();
            let has_update = merged.update_state == PlaneUpdateState::UpdateAvailable;
            let can_self_update = merged.can_self_update;
            let latest_version = merged.latest_version.clone();
            let manual_update_cmd = (merged.update_state == PlaneUpdateState::ManualRequired)
                .then(|| merged.manual_command.clone())
                .flatten();
            let version_label = merged.installed_version.as_ref().map(|v| format!("v{v}"));
            let override_val = overrides.get_for_plane(&pid).map(str::to_owned);
            let has_override = override_val.as_deref().is_some_and(|s| !s.is_empty());
            let expanded = self.expanded_planes.contains(&pid);
            let manual_expanded = self.expanded_manual_planes.contains(&pid);
            let err_output_expanded = self.expanded_install_errors.contains(&pid);
            let setup_cmds = skarn_runtime::plane_setup_commands(plane_kind);
            let auth_action_label = plane_auth_action_label(&merged);

            let (badge_label, badge_bg, badge_fg) =
                plane_status_badge(&merged, is_installing, is_uninstalling, &login_flow, t);
            #[cfg(test)]
            record_probe_label(
                &self.bounds_capture,
                format!("settings-plane-badge-{}", pid.as_str()),
                badge_label,
            );

            let path_line = if let Some(ref resolved) = plane.resolved_path {
                Some((resolved.clone(), t.ink_muted))
            } else if has_override {
                Some(("Configured override path not found".to_string(), t.warn))
            } else {
                None
            };

            let show_setup_cmds = (!is_installed || is_auth_req) && setup_cmds.is_some() && manual_expanded;
            let path_input = self.plane_path_inputs.get(&pid).cloned();
            let path_input_for_save = path_input.clone();
            let path_input_for_clear = path_input.clone();
            let path_input_for_browse = path_input.clone();
            let custom_target_for_install = custom_install_root.clone();

            let state = PlaneCardState {
                pid: &pid,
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
            };

            let card = div()
                .id(SharedString::from(format!("settings-plane-card-{}", pid.as_str())))
                .debug_selector({
                    let s = pid.as_str().to_string();
                    move || format!("settings-plane-card-{s}")
                })
                .relative()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .overflow_hidden()
                .p(px(SPACE_3))
                .rounded(px(RADIUS_SM))
                .bg(t.elevated)
                .border_1()
                .border_color(if expanded { t.pyrite.alpha(0.65) } else { t.grid_minor })
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(self.render_plane_header(
                    &state,
                    PlaneHeader {
                        pid_toggle,
                        pid_manual_toggle,
                        pid_update,
                        pid_install,
                        pid_login,
                        plane_kind,
                        label: &label,
                        version_label,
                        badge_label,
                        badge_bg,
                        badge_fg,
                        account_label: &account_label,
                        custom_target_for_install: &custom_target_for_install,
                        setup_cmds: &setup_cmds,
                        latest_version: &latest_version,
                        is_dark,
                        is_auth_req,
                        is_updating,
                        has_update,
                        can_self_update,
                        is_redetecting,
                        expanded,
                        manual_expanded,
                    },
                    t,
                    cx,
                ))
                .when_some(path_line, |col, (path_str, color)| {
                    col.child(
                        mono_label(TYPE_BADGE, color)
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .child(path_str),
                    )
                })
                .when(is_agy_login_active, |col| {
                    col.child(self.render_antigravity_login_strip(&login_flow, local_only, t, cx))
                })
                .when_some(install_failed, |col, (err_msg, snippet)| {
                    let has_snippet = snippet.is_some();
                    col.child(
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
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(140.0))
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.err)
                                            .child(err_msg),
                                    )
                                    .when(has_snippet, |row| {
                                        row.child(
                                            StudioButton::new(
                                                SharedString::from(format!(
                                                    "settings-plane-err-toggle-{}",
                                                    pid.as_str()
                                                )),
                                                if err_output_expanded {
                                                    "Hide output"
                                                } else {
                                                    "Show output"
                                                },
                                                t,
                                                ButtonVariant::Ghost,
                                                None,
                                                false,
                                            )
                                            .h(px(CONTROL_H_XS))
                                            .px(px(SPACE_1))
                                            .text_size(px(TYPE_BADGE))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !this
                                                    .expanded_install_errors
                                                    .remove(&pid_err_toggle)
                                                {
                                                    this.expanded_install_errors
                                                        .insert(pid_err_toggle.clone());
                                                }
                                                cx.notify();
                                            })),
                                        )
                                    }),
                            )
                            .when_some(
                                snippet.filter(|_| err_output_expanded),
                                |box_el, text| {
                                    box_el.child(
                                        mono_label(TYPE_BADGE, t.ink_secondary)
                                            .w_full()
                                            .min_w_0()
                                            .p(px(SPACE_2))
                                            .rounded(px(RADIUS_2))
                                            .bg(t.well)
                                            .child(text),
                                    )
                                },
                            ),
                    )
                })
                .when(show_setup_cmds, |col| {
                    let Some(cmds) = setup_cmds else {
                        return col;
                    };
                    let cmd_rows: Vec<(&'static str, &'static str, &'static str)> = if !is_installed {
                        vec![
                            ("INSTALL", cmds.install_cmd, "Install command copied"),
                            ("SIGN IN", cmds.login_cmd, "Sign-in command copied"),
                        ]
                    } else {
                        vec![("SIGN IN", cmds.login_cmd, "Sign-in command copied")]
                    };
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
                            .children(cmd_rows.into_iter().enumerate().map(|(c_idx, (tag, cmd, toast))| {
                                let cmd_copy = cmd.to_string();
                                let cmd_term = cmd.to_string();
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .text_size(px(TYPE_BADGE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_muted)
                                            .child(tag),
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
                                                mono_label(TYPE_BADGE, t.ink_primary)
                                                    .flex_1()
                                                    .min_w(px(140.0))
                                                    .overflow_hidden()
                                                    .truncate()
                                                    .px(px(SPACE_2))
                                                    .py(px(SPACE_1))
                                                    .rounded(px(concentric_radius(RADIUS_SM, SPACE_1)))
                                                    .bg(t.well)
                                                    .border_1()
                                                    .border_color(t.grid_minor)
                                                    .child(cmd),
                                            )
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "settings-plane-copy-{}-{c_idx}",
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    copy_text_with_toast(
                                                        &this.bridge,
                                                        cmd_copy.clone(),
                                                        toast,
                                                        cx,
                                                    );
                                                })),
                                            )
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "settings-plane-term-{}-{c_idx}",
                                                        pid.as_str()
                                                    )),
                                                    "Open in Terminal",
                                                    t,
                                                    ButtonVariant::Hairline,
                                                    Some(StudioIcon::Terminal),
                                                    false,
                                                )
                                                .h(px(CONTROL_H_XS))
                                                .px(px(SPACE_2))
                                                .text_size(px(TYPE_META))
                                                .tooltip(studio_tooltip(
                                                    t,
                                                    "Stage command in terminal without running it automatically",
                                                ))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.open_terminal_ready_with_command(
                                                            &cmd_term, cx,
                                                        );
                                                    });
                                                })),
                                            ),
                                    )
                            })),
                    )
                })
                .when_some(
                    manual_update_cmd,
                    |col, cmd| {
                        let cmd_copy = cmd.clone();
                        col.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .pt(px(SPACE_2))
                                .border_t_1()
                                .border_color(t.grid_minor)
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(
                                    mono_label(TYPE_BADGE, t.ink_secondary)
                                        .flex_1()
                                        .min_w(px(140.0))
                                        .truncate()
                                        .child(cmd),
                                )
                                .child(
                                    StudioButton::new(
                                        SharedString::from(format!(
                                            "settings-plane-manual-copy-{}",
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
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        copy_text_with_toast(
                                            &this.bridge,
                                            cmd_copy.clone(),
                                            "Update command copied",
                                            cx,
                                        );
                                    })),
                                ),
                        )
                    },
                )
                .when(expanded, |col| {
                    self.append_plane_details(
                        col,
                        &state,
                        PlaneDetails {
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
                        },
                        t,
                        cx,
                    )
                });

            #[cfg(test)]
            let card = card.child(probe_card(
                self.bounds_capture.clone(),
                match plane_kind {
                    PlaneKind::AntigravityAcp => "providers.plane.antigravity",
                    PlaneKind::ClaudeAgentCli => "providers.plane.claude_agent",
                    PlaneKind::CodexAppServer => "providers.plane.codex",
                    PlaneKind::GeminiCliAcp => "providers.plane.gemini_cli",
                    _ => "providers.plane.other",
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
            .child(install_location_bar)
            .children(rows);
        #[cfg(test)]
        let section = section.child(probe_card(
            self.bounds_capture.clone(),
            "providers.coding_planes_section",
        ));
        section
    }
}
