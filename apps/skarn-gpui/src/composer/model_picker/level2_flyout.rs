use super::level1_list::FlyoutHeader;
use super::*;

impl ComposerView {
    pub(super) fn render_model_level2(
        &self,
        picker: &ModelPickerContext,
        target: &ModelFlyoutTarget,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let t = picker.t;
        let is_dark = picker.is_dark;
        let narrow = picker.narrow;
        let planes = &picker.planes;
        let models = &picker.models;
        let active_plane = &picker.active_plane;
        let active_gateway_pid = &picker.active_gateway_pid;
        let active_id = &picker.active_id;
        let active_effort = &picker.active_effort;
        let reasoning_options = &picker.reasoning_options;
        let (target_brand, target_title, target_plane_id, target_account_label, is_plane_target) =
            match target {
                ModelFlyoutTarget::Plane(pid) => {
                    let desc = planes.iter().find(|p| &p.id == pid);
                    let brand = desc
                        .map(|p| brand_for_plane(p.kind))
                        .unwrap_or(BrandId::Skarn);
                    let title = desc
                        .map(plane_display_label)
                        .unwrap_or(pid.as_str())
                        .to_string();
                    let acct = desc.and_then(|p| p.account_label.clone());
                    (brand, title, pid.clone(), acct, true)
                }
                ModelFlyoutTarget::Provider(pid) => (
                    brand_for_provider(pid),
                    provider_display_label(pid).to_string(),
                    skarn_protocol::PlaneId::native_skarn(),
                    None,
                    false,
                ),
            };
        let (is_models_refreshing, refresh_status_msg) = if is_plane_target {
            self.bridge.read_with(cx, |b, _| {
                b.merged_plane(&target_plane_id)
                    .map(|m| (m.models_refreshing, m.refresh_status))
                    .unwrap_or((false, None))
            })
        } else {
            (false, None)
        };

        let (all_scoped, empty_note) =
            scoped_models_for_target(target, planes, models, active_gateway_pid);
        let show_search = should_show_model_quick_search(all_scoped.len());
        let query = if show_search {
            self.model_search_query.trim().to_ascii_lowercase()
        } else {
            String::new()
        };
        let filtered: Vec<SwitcherModelRow> = all_scoped
            .into_iter()
            .filter(|m| {
                if query.is_empty() {
                    true
                } else {
                    m.id.to_ascii_lowercase().contains(&query)
                        || m.display_name.to_ascii_lowercase().contains(&query)
                }
            })
            .collect();
        let has_rows = !filtered.is_empty();
        let active_plane_effort_variants: Vec<(String, String)> = if is_plane_target {
            filtered
                .iter()
                .find(|m| {
                    active_plane.id == target_plane_id
                        && active_id.as_deref().is_some_and(|aid| {
                            m.id == aid || m.effort_variants.iter().any(|(_, slug)| slug == aid)
                        })
                })
                .map(|m| m.effort_variants.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let target_matches_active =
            effort_bar_targets_active(target, &active_plane.id, active_gateway_pid);
        let target_plane_for_refresh = target_plane_id.clone();

        let l2_sink = self.model_level2_bounds.clone();
        let l2_trig_check = self.model_trigger_bounds.clone();
        let l2_l1_check = self.model_level1_bounds.clone();
        let l2_l2_check = self.model_level2_bounds.clone();
        let panel = div()
            .id("composer-model-level2")
            .debug_selector(|| "composer-model-level2".to_string())
            .relative()
            .w(px(if narrow { 268.0 } else { LEVEL2_WIDTH_PX }))
            .rounded(px(RADIUS_MD))
            .bg(t.surface_floating)
            .border_1()
            .border_color(t.grid_major)
            .flex()
            .flex_col()
            .overflow_hidden()
            .flex_shrink_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let inside_model_ui = l2_trig_check
                    .get()
                    .is_some_and(|b| b.contains(&ev.position))
                    || l2_l1_check.get().is_some_and(|b| b.contains(&ev.position))
                    || l2_l2_check.get().is_some_and(|b| b.contains(&ev.position));
                if inside_model_ui {
                    return;
                }
                if this.active_popover == Some(ActivePopover::Model) {
                    this.set_active_popover(None, cx.reduce_motion());
                    cx.notify();
                }
            }))
            .child(
                gpui::canvas(
                    move |b, _, _| {
                        l2_sink.set(Some(b));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            );
        self.render_model_search_header(
            panel,
            picker,
            FlyoutHeader {
                target_brand,
                target_title,
                target_account_label,
                is_plane_target,
                is_models_refreshing,
                target_plane_for_refresh,
                refresh_status_msg,
                show_search,
            },
            cx,
        )
        // Scrollable model list
        .child(
            div()
                .id("composer-model-popover-list")
                .flex_1()
                .min_h_0()
                .max_h(px(264.0))
                .overflow_y_scroll()
                .track_scroll(&self.model_list_scroll)
                .p(px(SPACE_1))
                .flex()
                .flex_col()
                .gap(px(SPACE_HALF))
                .when(!has_rows, |list| {
                    list.child(self.render_model_empty_state(
                        picker,
                        is_plane_target,
                        &target_plane_id,
                        query.is_empty(),
                        empty_note,
                        cx,
                    ))
                })
                .children(filtered.into_iter().map(|model| {
                    let is_selected = active_plane.id == target_plane_id
                        && active_id.as_deref().is_some_and(|aid| {
                            model.id == aid
                                || model.effort_variants.iter().any(|(_, slug)| slug == aid)
                        });
                    let effort_count_tag: Option<String> = if model.effort_variants.len() > 1 {
                        Some(
                            model
                                .effort_variants
                                .iter()
                                .map(|(e, _)| short_effort_label(e))
                                .collect::<Vec<_>>()
                                .join("/"),
                        )
                    } else {
                        None
                    };
                    let model_id = model.id.clone();
                    let plane_id = target_plane_id.clone();
                    div()
                        .id(SharedString::from(format!(
                            "model-option-{}-{}",
                            plane_id.as_str(),
                            model.id
                        )))
                        .w_full()
                        .min_h(px(29.0))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .rounded(px(RADIUS_SM))
                        .bg(if is_selected {
                            t.surface_active
                        } else {
                            gpui::rgba(0x0000_0000)
                        })
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .text_size(px(TYPE_UI))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let chosen_plane = plane_id.clone();
                            let chosen_model = model_id.clone();
                            let _ = this.bridge.update(cx, |b, cx| {
                                b.select_plane_and_model(chosen_plane, chosen_model, cx)
                            });
                            this.model_search_query.clear();
                            this.model_search_input
                                .update(cx, |inp, cx| inp.set_value("", cx));
                            this.set_active_popover(None, cx.reduce_motion());
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .min_w_0()
                                .flex_1()
                                .child(render_brand_icon(model.builder_brand, 15.0, is_dark))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(if is_selected {
                                            t.ink_bright
                                        } else {
                                            t.ink_primary
                                        })
                                        .child(model.display_name),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .flex_shrink_0()
                                .when_some(
                                    effort_count_tag.or_else(|| model.tier_tag.map(str::to_owned)),
                                    |r, tag| {
                                        r.child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child(tag),
                                        )
                                    },
                                )
                                .when(is_selected, |row| {
                                    row.child(icon(StudioIcon::Check, ICON_SM, t.pyrite))
                                }),
                        )
                })),
        )
        // Live plane effort-tier bar when the selected model groups multiple
        // CLI effort slugs (e.g. `low` / `medium` / `high` / `xhigh`).
        .when(
            target_matches_active && active_plane_effort_variants.len() > 1,
            |panel| {
                let eff_plane_id = target_plane_id.clone();
                panel
                    .child(div().h(px(1.0)).mx(px(SPACE_2)).bg(t.grid_minor))
                    .child(
                        div()
                            .id("composer-model-live-effort-bar")
                            .debug_selector(|| "composer-model-live-effort-bar".to_string())
                            .px(px(SPACE_2))
                            .py(px(SPACE_2))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(
                                div()
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_muted)
                                    .child("Thinking Effort"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .children(active_plane_effort_variants.iter().enumerate().map(
                                        |(idx, (eff, slug))| {
                                            let is_cur =
                                                active_id.as_deref() == Some(slug.as_str());
                                            let target_pid = eff_plane_id.clone();
                                            let target_slug = slug.clone();
                                            div()
                                                .id(("composer-live-effort-pill", idx))
                                                .h(px(crate::theme::CONTROL_H_XS))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_SM))
                                                .bg(if is_cur { t.pyrite } else { t.surface })
                                                .border_1()
                                                .border_color(if is_cur {
                                                    t.pyrite
                                                } else {
                                                    t.grid_minor
                                                })
                                                .hover(|s| {
                                                    if is_cur {
                                                        s
                                                    } else {
                                                        s.bg(t.surface_hover)
                                                            .border_color(t.grid_major)
                                                    }
                                                })
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .font_weight(if is_cur {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if is_cur {
                                                    t.pyrite_ink
                                                } else {
                                                    t.ink_secondary
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    let pid = target_pid.clone();
                                                    let model_slug = target_slug.clone();
                                                    let _ = this.bridge.update(cx, |b, cx| {
                                                        b.select_plane_and_model(
                                                            pid, model_slug, cx,
                                                        )
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(short_effort_label(eff))
                                        },
                                    )),
                            ),
                    )
            },
        )
        // Inline Thinking Effort bar at bottom of Level 2 — strictly scoped to
        // the active plane/provider so browsing another provider never mutates it.
        .when(
            target_matches_active
                && active_plane_effort_variants.len() <= 1
                && !reasoning_options.is_empty(),
            |panel| {
                panel
                    .child(div().h(px(1.0)).mx(px(SPACE_2)).bg(t.grid_minor))
                    .child(
                        div()
                            .id("composer-model-effort-bar")
                            .debug_selector(|| "composer-model-effort-bar".to_string())
                            .px(px(SPACE_2))
                            .py(px(SPACE_2))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_muted)
                                    .child("Thinking Effort"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .children(reasoning_options.iter().map(|opt| {
                                        let selected = active_effort
                                            .as_deref()
                                            .is_some_and(|e| e.eq_ignore_ascii_case(&opt.id));
                                        let opt_id = opt.id.clone();
                                        let label = effort_display_label(&opt.label);
                                        div()
                                            .id(SharedString::from(format!(
                                                "effort-opt-{}",
                                                opt.id
                                            )))
                                            .h(px(22.0))
                                            .px(px(SPACE_2))
                                            .rounded(px(RADIUS_SM))
                                            .bg(if selected {
                                                t.surface_active
                                            } else {
                                                t.surface
                                            })
                                            .border_1()
                                            .border_color(if selected {
                                                t.pyrite
                                            } else {
                                                t.grid_minor
                                            })
                                            .hover(|s| s.bg(t.surface_hover))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(if selected {
                                                t.ink_bright
                                            } else {
                                                t.ink_secondary
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                let chosen = opt_id.clone();
                                                this.bridge.update(cx, |b, cx| {
                                                    b.set_reasoning_effort(Some(chosen), cx);
                                                });
                                                cx.notify();
                                            }))
                                            .child(label)
                                    })),
                            ),
                    )
            },
        )
    }

    fn render_model_empty_state(
        &self,
        picker: &ModelPickerContext,
        is_plane_target: bool,
        target_plane_id: &skarn_protocol::PlaneId,
        query_is_empty: bool,
        empty_note: Option<String>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let t = picker.t;
        let plane_desc = if is_plane_target {
            picker.planes.iter().find(|p| &p.id == target_plane_id)
        } else {
            None
        };
        let plane_needs_setup = plane_desc.is_some_and(|p| !p.available);
        let (plane_auth_req, model_local_only, model_installing) =
            self.bridge.read_with(cx, |b, _| {
                (
                    plane_desc.is_some_and(|p| p.available && b.is_plane_auth_required(&p.id)),
                    b.local_only,
                    plane_desc.is_some_and(|p| b.is_plane_installing(&p.id)),
                )
            });
        let setup_cmds = plane_desc.and_then(|p| skarn_runtime::plane_setup_commands(p.kind));
        let copy_cmd = if plane_needs_setup {
            setup_cmds.map(|c| {
                (
                    c.install_cmd,
                    "Copy install command",
                    "Install command copied",
                )
            })
        } else if plane_auth_req {
            setup_cmds.map(|c| (c.login_cmd, "Copy login command", "Login command copied"))
        } else {
            None
        };
        let setup_plane_id = target_plane_id.clone();
        let action_plane_id = target_plane_id.clone();

        div()
            .px(px(SPACE_2))
            .py(px(SPACE_3))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .text_size(px(TYPE_META))
                    .text_color(if plane_auth_req { t.warn } else { t.ink_muted })
                    .child(if !query_is_empty {
                        "No matching models.".to_string()
                    } else if let Some(desc) = plane_desc {
                        if !desc.available || plane_auth_req {
                            plane_setup_detail(desc.kind, plane_auth_req)
                        } else {
                            empty_note.unwrap_or_else(|| "No models available.".to_string())
                        }
                    } else {
                        empty_note.unwrap_or_else(|| "No models available.".to_string())
                    }),
            )
            .when(
                is_plane_target && query_is_empty && (plane_needs_setup || plane_auth_req),
                |col| {
                    col.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_1))
                            .when(!model_installing, |row| {
                                let is_install = plane_needs_setup;
                                let pid = action_plane_id.clone();
                                row.child(
                                    div()
                                        .id("composer-model-primary-action-btn")
                                        .h(px(crate::theme::CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(if model_local_only {
                                            t.surface
                                        } else {
                                            t.pyrite
                                        })
                                        .text_size(px(TYPE_META))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if model_local_only {
                                            t.ink_disabled
                                        } else {
                                            t.pyrite_ink
                                        })
                                        .when(!model_local_only, |b| {
                                            b.cursor_pointer().hover(|s| s.opacity(0.9))
                                        })
                                        .when(model_local_only, |b| b.opacity(0.6))
                                        .tooltip(studio_tooltip(
                                            t,
                                            if model_local_only {
                                                "Disabled in Local-only privacy mode"
                                            } else if is_install {
                                                "One-click install into your configured folder"
                                            } else if plane_desc.is_some_and(|p| {
                                                p.kind == PlaneKind::AntigravityAcp
                                            }) {
                                                "Start sign-in flow in Settings"
                                            } else {
                                                "Open browser sign-in flow in Terminal"
                                            },
                                        ))
                                        .flex()
                                        .items_center()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if model_local_only {
                                                return;
                                            }
                                            let target = pid.clone();
                                            if is_install {
                                                this.bridge.update(cx, |b, cx| {
                                                    let dir =
                                                        b.plane_install_root().map(str::to_owned);
                                                    let _ = b
                                                        .install_plane_cli_with_cx(target, dir, cx);
                                                });
                                            } else {
                                                this.set_active_popover(None, cx.reduce_motion());
                                                this.bridge.update(cx, |b, cx| {
                                                    let _ = b.login_plane_cli_with_cx(target, cx);
                                                });
                                            }
                                            cx.notify();
                                        }))
                                        .child(if is_install { "Install" } else { "Sign in" }),
                                )
                            })
                            .when(model_installing, |row| {
                                row.child(
                                    div()
                                        .h(px(crate::theme::CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.pyrite)
                                        .child(spinner_icon(
                                            "composer-model-install-spin",
                                            ICON_XS,
                                            t.pyrite,
                                            true,
                                            cx.reduce_motion(),
                                        ))
                                        .child("Installing…"),
                                )
                            })
                            .child(
                                div()
                                    .id("composer-model-setup-plane-btn")
                                    .debug_selector(|| "composer-model-setup-plane-btn".to_string())
                                    .h(px(crate::theme::CONTROL_H_XS))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(t.surface)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_primary)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.set_active_popover(None, cx.reduce_motion());
                                        let pid = setup_plane_id.clone();
                                        this.bridge.update(cx, |b, cx| {
                                            b.open_settings_for_plane(pid, cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child("Set up in Settings"),
                            )
                            .when_some(copy_cmd, |row, (cmd, btn_label, toast_msg)| {
                                let cmd_str = cmd.to_string();
                                row.child(
                                    div()
                                        .id("composer-model-copy-cmd-btn")
                                        .h(px(crate::theme::CONTROL_H_XS))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(t.surface)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_secondary)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                cmd_str.clone(),
                                            ));
                                            this.bridge.update(cx, |b, cx| {
                                                b.push_toast(
                                                    ToastTone::Ok,
                                                    toast_msg,
                                                    None,
                                                    None,
                                                    cx,
                                                );
                                            });
                                        }))
                                        .child(btn_label),
                                )
                            }),
                    )
                },
            )
            .when(!is_plane_target && query_is_empty, |col| {
                col.child(
                    div()
                        .id("composer-model-open-settings-link")
                        .text_size(px(TYPE_META))
                        .text_color(t.pyrite)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.85))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_active_popover(None, cx.reduce_motion());
                            this.bridge.update(cx, |b, cx| {
                                b.open_settings(SettingsTab::Providers, cx);
                            });
                            cx.notify();
                        }))
                        .child("Open Settings →"),
                )
            })
    }
}
