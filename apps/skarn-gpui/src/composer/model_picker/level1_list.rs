use super::*;

const BYOK_CANONICAL_PROVIDERS: [(&str, &str); 6] = [
    ("anthropic", "Anthropic"),
    ("openai", "OpenAI"),
    ("google", "Google"),
    ("nvidia", "NVIDIA NIM"),
    ("openrouter", "OpenRouter"),
    ("ollama", "Ollama"),
];

fn canonical_byok_providers(active_gateway_pid: &str) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = BYOK_CANONICAL_PROVIDERS
        .iter()
        .map(|(id, label)| ((*id).to_string(), (*label).to_string()))
        .collect();
    let norm = normalize_provider_key(active_gateway_pid);
    if !norm.is_empty() && norm != "skarn" && !list.iter().any(|(id, _)| id == &norm) {
        list.push((norm.clone(), provider_display_label(&norm).to_string()));
    }
    list
}

pub(super) struct FlyoutHeader {
    pub(super) target_brand: BrandId,
    pub(super) target_title: String,
    pub(super) target_account_label: Option<String>,
    pub(super) is_plane_target: bool,
    pub(super) is_models_refreshing: bool,
    pub(super) target_plane_for_refresh: skarn_protocol::PlaneId,
    pub(super) refresh_status_msg: Option<String>,
    pub(super) show_search: bool,
}

impl ComposerView {
    pub(super) fn render_model_level1(
        &self,
        picker: &ModelPickerContext,
        focused_target: Option<&ModelFlyoutTarget>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let t = picker.t;
        let is_dark = picker.is_dark;
        let narrow = picker.narrow;
        let planes = &picker.planes;
        let models = &picker.models;
        let active_plane = &picker.active_plane;
        let active_gateway_pid = &picker.active_gateway_pid;
        let plane_updates_checking = picker.plane_updates_checking;

        let model_level1_sink = self.model_level1_bounds.clone();
        let model_trigger_out_check_l1 = self.model_trigger_bounds.clone();
        let model_level1_out_check_l1 = self.model_level1_bounds.clone();
        let model_level2_out_check_l1 = self.model_level2_bounds.clone();

        let coding_planes: Vec<PlaneDescriptor> = planes
            .iter()
            .filter(|p| !p.id.is_native_skarn())
            .cloned()
            .collect();
        let byok_providers = canonical_byok_providers(active_gateway_pid);
        let norm_active_gateway = normalize_provider_key(active_gateway_pid);
        let active_plane_id_for_refresh = active_plane.id.clone();

        div()
            .id("composer-model-level1")
            .debug_selector(|| "composer-model-level1".to_string())
            .relative()
            .w(px(LEVEL1_WIDTH_PX))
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
                let inside_model_ui = model_trigger_out_check_l1
                    .get()
                    .is_some_and(|b| b.contains(&ev.position))
                    || model_level1_out_check_l1
                        .get()
                        .is_some_and(|b| b.contains(&ev.position))
                    || model_level2_out_check_l1
                        .get()
                        .is_some_and(|b| b.contains(&ev.position));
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
                        model_level1_sink.set(Some(b));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            // Header: Plane & Provider + Refresh
            .child(
                div()
                    .h(px(30.0))
                    .px(px(SPACE_3))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .text_size(px(TYPE_META))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_secondary)
                            .child("Plane & Provider"),
                    )
                    .child(
                        div()
                            .id("composer-model-refresh-btn")
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(RADIUS_SM))
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(studio_tooltip(t, "Refresh plane status & usage"))
                            .when(!plane_updates_checking, |b| {
                                b.cursor_pointer()
                                    .hover(|s| s.bg(t.surface_hover))
                                    .active(|s| s.bg(t.surface_active))
                            })
                            .when(plane_updates_checking, |b| b.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let pid = active_plane_id_for_refresh.clone();
                                this.bridge.update(cx, |b, cx| {
                                    let _ = b.refresh_plane_usage_with_cx(pid, cx);
                                    let _ = b.check_plane_updates_with_cx(cx);
                                });
                                cx.notify();
                            }))
                            .child(icon(StudioIcon::Refresh, ICON_SM, t.ink_muted)),
                    ),
            )
            // Group 1: Coding Planes
            .child(
                div()
                    .p(px(SPACE_1))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_HALF))
                    .children(coding_planes.into_iter().enumerate().map(|(idx, plane)| {
                        let is_active_plane = plane.id == active_plane.id;
                        let is_focused =
                            focused_target == Some(&ModelFlyoutTarget::Plane(plane.id.clone()));
                        let label = plane_display_label(&plane).to_string();
                        let brand = brand_for_plane(plane.kind);
                        let pid_hover = plane.id.clone();
                        let pid_click = plane.id.clone();
                        let available = plane.available;
                        div()
                            .id(("switcher-plane-row", idx))
                            .debug_selector(move || format!("switcher-plane-{}", plane.id.as_str()))
                            .h(px(30.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(if is_focused {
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
                            .when(!narrow, |row| {
                                row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                    let next = ModelFlyoutTarget::Plane(pid_hover.clone());
                                    if *hovered {
                                        if this.model_flyout_target.as_ref() == Some(&next) {
                                            this.model_hover_pending = None;
                                            return;
                                        }
                                        this.model_hover_pending = Some(next.clone());
                                        this.model_hover_task = cx.spawn(async move |weak, cx| {
                                            cx.background_executor()
                                                .timer(Duration::from_millis(120))
                                                .await;
                                            let _ = weak.update(cx, |v, cx| {
                                                if v.model_hover_pending.as_ref() == Some(&next) {
                                                    v.model_hover_pending = None;
                                                    v.model_flyout_target = Some(next);
                                                    v.model_search_query.clear();
                                                    v.model_search_input.update(cx, |inp, cx| {
                                                        inp.set_value("", cx)
                                                    });
                                                    v.model_list_scroll
                                                        .set_offset(point(px(0.0), px(0.0)));
                                                    cx.notify();
                                                }
                                            });
                                        });
                                    } else if this.model_hover_pending.as_ref() == Some(&next) {
                                        this.model_hover_pending = None;
                                        this.model_hover_task = gpui::Task::ready(());
                                    }
                                }))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let next = ModelFlyoutTarget::Plane(pid_click.clone());
                                this.model_flyout_target = Some(next);
                                this.model_flyout_narrow_in_level2 = true;
                                this.model_search_query.clear();
                                this.model_search_input
                                    .update(cx, |inp, cx| inp.set_value("", cx));
                                this.model_list_scroll.set_offset(point(px(0.0), px(0.0)));
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .min_w_0()
                                    .flex_1()
                                    .child(render_brand_icon(brand, BRAND_MD, is_dark))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(TYPE_UI))
                                            .font_weight(if is_active_plane {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if is_active_plane {
                                                t.ink_bright
                                            } else if available {
                                                t.ink_primary
                                            } else {
                                                t.ink_muted
                                            })
                                            .child(label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .flex_shrink_0()
                                    .when(is_active_plane, |r| {
                                        r.child(
                                            div()
                                                .w(px(5.0))
                                                .h(px(5.0))
                                                .rounded(px(RADIUS_PILL))
                                                .bg(t.pyrite),
                                        )
                                    })
                                    .when(!is_active_plane && !available, |r| {
                                        r.child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child("Setup"),
                                        )
                                    })
                                    .child(icon(StudioIcon::ChevronRight, ICON_SM, t.ink_muted)),
                            )
                    })),
            )
            // Hairline + Section label
            .child(div().h(px(1.0)).mx(px(SPACE_2)).bg(t.grid_minor))
            .child(
                div()
                    .px(px(SPACE_3))
                    .pt(px(SPACE_2))
                    .pb(px(SPACE_HALF))
                    .font_family(FONT_MONO)
                    .text_size(px(TYPE_BADGE))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.ink_muted)
                    .child("BYOK · Skarn Native"),
            )
            // Group 2: BYOK Providers
            .child(
                div()
                    .px(px(SPACE_1))
                    .pb(px(SPACE_1))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_HALF))
                    .children(
                        byok_providers
                            .into_iter()
                            .enumerate()
                            .map(|(idx, (pid, label))| {
                                let is_active_provider =
                                    active_plane.id.is_native_skarn() && pid == norm_active_gateway;
                                let is_focused = focused_target
                                    == Some(&ModelFlyoutTarget::Provider(pid.clone()));
                                let brand = brand_for_provider(&pid);
                                let (prov_models, _) = scoped_models_for_target(
                                    &ModelFlyoutTarget::Provider(pid.clone()),
                                    planes,
                                    models,
                                    active_gateway_pid,
                                );
                                let count = prov_models.len();
                                let pid_hover = pid.clone();
                                let pid_click = pid.clone();
                                div()
                                    .id(("switcher-provider-row", idx))
                                    .debug_selector(move || format!("switcher-provider-{pid}"))
                                    .h(px(29.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if is_focused {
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
                                    .when(!narrow, |row| {
                                        row.on_hover(cx.listener(
                                            move |this, hovered: &bool, _, cx| {
                                                let next =
                                                    ModelFlyoutTarget::Provider(pid_hover.clone());
                                                if *hovered {
                                                    if this.model_flyout_target.as_ref()
                                                        == Some(&next)
                                                    {
                                                        this.model_hover_pending = None;
                                                        return;
                                                    }
                                                    this.model_hover_pending = Some(next.clone());
                                                    this.model_hover_task =
                                                        cx.spawn(async move |weak, cx| {
                                                            cx.background_executor()
                                                                .timer(Duration::from_millis(120))
                                                                .await;
                                                            let _ = weak.update(cx, |v, cx| {
                                                                if v.model_hover_pending.as_ref()
                                                                    == Some(&next)
                                                                {
                                                                    v.model_hover_pending = None;
                                                                    v.model_flyout_target =
                                                                        Some(next);
                                                                    v.model_search_query.clear();
                                                                    v.model_search_input.update(
                                                                        cx,
                                                                        |inp, cx| {
                                                                            inp.set_value("", cx)
                                                                        },
                                                                    );
                                                                    v.model_list_scroll.set_offset(
                                                                        point(px(0.0), px(0.0)),
                                                                    );
                                                                    cx.notify();
                                                                }
                                                            });
                                                        });
                                                } else if this.model_hover_pending.as_ref()
                                                    == Some(&next)
                                                {
                                                    this.model_hover_pending = None;
                                                    this.model_hover_task = gpui::Task::ready(());
                                                }
                                            },
                                        ))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let next = ModelFlyoutTarget::Provider(pid_click.clone());
                                        this.model_flyout_target = Some(next);
                                        this.model_flyout_narrow_in_level2 = true;
                                        this.model_search_query.clear();
                                        this.model_search_input
                                            .update(cx, |inp, cx| inp.set_value("", cx));
                                        this.model_list_scroll.set_offset(point(px(0.0), px(0.0)));
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_2))
                                            .min_w_0()
                                            .flex_1()
                                            .child(render_brand_icon(brand, BRAND_MD, is_dark))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(TYPE_UI))
                                                    .font_weight(if is_active_provider {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if is_active_provider {
                                                        t.ink_bright
                                                    } else if count > 0 {
                                                        t.ink_primary
                                                    } else {
                                                        t.ink_muted
                                                    })
                                                    .child(label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .flex_shrink_0()
                                            .when(count > 0, |r| {
                                                r.child(
                                                    div()
                                                        .font_family(FONT_MONO)
                                                        .font_features(tabular_nums())
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(if is_active_provider {
                                                            t.pyrite
                                                        } else {
                                                            t.ink_muted
                                                        })
                                                        .child(format!("{count}")),
                                                )
                                            })
                                            .child(icon(
                                                StudioIcon::ChevronRight,
                                                ICON_SM,
                                                t.ink_muted,
                                            )),
                                    )
                            }),
                    ),
            )
            // Hairline footer: View Usage & Configure Providers
            .child(div().h(px(1.0)).mx(px(SPACE_2)).bg(t.grid_minor))
            .child(
                div()
                    .p(px(SPACE_1))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_HALF))
                    .child(
                        div()
                            .id("composer-model-view-usage")
                            .h(px(27.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .active(|s| s.bg(t.surface_active))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_workspace_popover(cx.reduce_motion(), cx);
                                cx.notify();
                            }))
                            .child("View Usage")
                            .child(icon(StudioIcon::ChevronRight, ICON_SM, t.ink_muted)),
                    )
                    .child(
                        div()
                            .id("composer-model-configure-providers")
                            .h(px(27.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .active(|s| s.bg(t.surface_active))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.set_active_popover(None, cx.reduce_motion());
                                this.bridge.update(cx, |b, cx| {
                                    b.open_settings(SettingsTab::Providers, cx);
                                });
                                cx.notify();
                            }))
                            .child("Configure Providers…"),
                    ),
            )
    }

    pub(super) fn render_model_search_header(
        &self,
        panel: gpui::Stateful<gpui::Div>,
        picker: &ModelPickerContext,
        header: FlyoutHeader,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let t = picker.t;
        let is_dark = picker.is_dark;
        let narrow = picker.narrow;
        let FlyoutHeader {
            target_brand,
            target_title,
            target_account_label,
            is_plane_target,
            is_models_refreshing,
            target_plane_for_refresh,
            refresh_status_msg,
            show_search,
        } = header;

        panel
            // Header: optional Back + logo + title + optional refresh
            .child(
                div()
                    .h(px(30.0))
                    .px(px(SPACE_2))
                    .border_b_1()
                    .border_color(t.grid_minor)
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
                            .when(narrow, |hdr| {
                                hdr.child(
                                    div()
                                        .id("composer-model-level2-back")
                                        .h(px(22.0))
                                        .px(px(SPACE_1))
                                        .rounded(px(RADIUS_SM))
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_secondary)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.model_flyout_narrow_in_level2 = false;
                                            this.model_search_query.clear();
                                            cx.notify();
                                        }))
                                        .child(icon(
                                            StudioIcon::ChevronLeft,
                                            ICON_SM,
                                            t.ink_secondary,
                                        ))
                                        .child("Back"),
                                )
                            })
                            .child(render_brand_icon(target_brand, BRAND_SM, is_dark))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(TYPE_META))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_primary)
                                            .child(target_title),
                                    )
                                    .when_some(target_account_label.clone(), |title_row, acct| {
                                        title_row.child(
                                            mono_label(TYPE_BADGE, t.ink_muted)
                                                .min_w_0()
                                                .truncate()
                                                .child(acct),
                                        )
                                    }),
                            ),
                    )
                    .when(is_plane_target, |hdr| {
                        hdr.child(
                            div()
                                .id("composer-model-level2-refresh")
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(RADIUS_SM))
                                .tooltip(studio_tooltip(
                                    t,
                                    if is_models_refreshing {
                                        "Refreshing models…"
                                    } else {
                                        "Refresh plane models & usage"
                                    },
                                ))
                                .when(!is_models_refreshing, |btn| {
                                    btn.hover(|s| s.bg(t.surface_hover))
                                        .active(|s| s.bg(t.surface_active))
                                        .cursor_pointer()
                                })
                                .when(is_models_refreshing, |btn| btn.opacity(0.75))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if is_models_refreshing {
                                        return;
                                    }
                                    let pid = target_plane_for_refresh.clone();
                                    let bridge = this.bridge.clone();
                                    cx.defer(move |cx| {
                                        bridge.update(cx, |b, cx| {
                                            let _ = b.refresh_plane_models_with_cx(
                                                Some(pid.clone()),
                                                cx,
                                            );
                                            let _ = b.refresh_plane_usage_with_cx(pid, cx);
                                            let _ = b.check_plane_updates_with_cx(cx);
                                        });
                                    });
                                }))
                                .child(if is_models_refreshing {
                                    spinner_icon(
                                        "composer-model-level2-refresh-spin",
                                        ICON_SM,
                                        t.pyrite,
                                        true,
                                        cx.reduce_motion(),
                                    )
                                    .into_any_element()
                                } else {
                                    icon(StudioIcon::Refresh, ICON_SM, t.ink_muted)
                                        .into_any_element()
                                }),
                        )
                    }),
            )
            // Inline refresh status strip when refreshing or reporting an outcome
            .when_some(
                refresh_status_msg.filter(|_| is_plane_target),
                |panel, status_msg| {
                    let lower = status_msg.to_ascii_lowercase();
                    let status_color = if is_models_refreshing {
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
                    };
                    panel.child(
                        div()
                            .id("composer-model-level2-refresh-status")
                            .debug_selector(|| "composer-model-level2-refresh-status".to_string())
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .border_b_1()
                            .border_color(t.grid_minor)
                            .bg(t.well)
                            .text_size(px(TYPE_BADGE))
                            .font_family(FONT_MONO)
                            .text_color(status_color)
                            .min_w_0()
                            .truncate()
                            .child(status_msg),
                    )
                },
            )
            // Quick search ONLY when scoped target has > 10 models
            .when(show_search, |panel| {
                panel.child(
                    div()
                        .id("composer-model-quick-search")
                        .debug_selector(|| "composer-model-quick-search".to_string())
                        .p(px(SPACE_2))
                        .border_b_1()
                        .border_color(t.grid_minor)
                        .flex_shrink_0()
                        .child(self.model_search_input.clone()),
                )
            })
    }
}
