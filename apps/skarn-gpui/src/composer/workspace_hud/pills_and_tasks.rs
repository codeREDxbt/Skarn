use super::*;

impl ComposerView {
    pub(super) fn render_hud_pills(
        &self,
        t: StudioTheme,
        state: HudPills<'_>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let HudPills {
            todo_summary,
            animate_task_peak,
            ws_open,
            is_worktree,
            active_plane,
            is_dark,
            is_scratch,
            ws_pill_label,
            low_quota_token,
            plane_update_token,
            show_diff_pill,
            diff_stats,
            show_task_peak,
            tasks_inspector_open,
            has_todos,
            is_streaming,
            tasks_open,
        } = state;
        let ws_pill_sink = self.ws_pill_bounds.clone();
        let tasks_pill_sink = self.tasks_pill_bounds.clone();
        #[cfg(test)]
        let hud_strip_sink = self.last_hud_bounds.clone();
        #[cfg(test)]
        let hud_ws_pill_sink = self.last_hud_bounds.clone();
        #[cfg(test)]
        let hud_diff_pill_sink = self.last_hud_bounds.clone();
        #[cfg(test)]
        let hud_tasks_pill_sink = self.last_hud_bounds.clone();

        // Compact pill status dot/icon for Active Task Peak Pill.
        // Strictly static unless `is_streaming && !reduce_motion && (has_in_progress || !has_todos)`.
        let task_pill_indicator = if todo_summary.all_completed {
            icon(StudioIcon::Check, ICON_XS, t.ok).into_any_element()
        } else if animate_task_peak {
            let dot_id = SharedString::from("composer-task-pill-pulse");
            div()
                .w(px(8.0))
                .h(px(8.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id(dot_id.clone())
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(t.pyrite)
                        .with_animation(
                            dot_id,
                            Animation::new(Duration::from_millis(1200))
                                .repeat_synced()
                                .with_easing(ease_in_out),
                            |el, delta| {
                                // Opacity-only pulse: zero layout geometry (`w`/`h`) churn.
                                let wave = 0.5 - 0.5 * (delta * std::f32::consts::TAU).cos();
                                el.opacity(0.35 + 0.65 * wave)
                            },
                        ),
                )
                .into_any_element()
        } else if todo_summary.has_in_progress {
            div()
                .w(px(6.0))
                .h(px(6.0))
                .flex_shrink_0()
                .rounded(px(RADIUS_PILL))
                .bg(t.warn.alpha(0.85))
                .into_any_element()
        } else {
            div()
                .w(px(5.5))
                .h(px(5.5))
                .flex_shrink_0()
                .rounded(px(RADIUS_PILL))
                .bg(t.ink_muted.alpha(0.75))
                .into_any_element()
        };

        div()
            .id("composer-grounding-strip")
            .relative()
            .w_full()
            .min_w_0()
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .when(cfg!(test), |el| {
                #[cfg(test)]
                {
                    el.child(
                        gpui::canvas(
                            move |b, _, _| {
                                hud_strip_sink.borrow_mut().strip = Some(b);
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
            // Left cluster: Workspace HUD pill (active plane + mode) + Live Working-Tree Diff pill
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("composer-workspace-badge")
                            .relative()
                            .max_w(px(280.0))
                            .min_w_0()
                            .overflow_hidden()
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(if ws_open { t.elevated } else { t.surface })
                            .border_1()
                            .border_color(if ws_open { t.pyrite } else { t.grid_minor })
                            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let reduce = cx.reduce_motion();
                                if this.active_popover == Some(ActivePopover::Workspace) {
                                    this.set_active_popover(None, reduce);
                                } else {
                                    this.open_workspace_popover(reduce, cx);
                                    window.focus(&this.focus_handle, cx);
                                }
                                cx.notify();
                            }))
                            .child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        ws_pill_sink.set(Some(b));
                                        #[cfg(test)]
                                        {
                                            hud_ws_pill_sink.borrow_mut().workspace_pill = Some(b);
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0()
                                .size_full(),
                            )
                            .when(is_worktree, |pill| {
                                pill.child(
                                    div()
                                        .w(px(5.5))
                                        .h(px(5.5))
                                        .flex_shrink_0()
                                        .rounded(px(RADIUS_PILL))
                                        .bg(t.pyrite),
                                )
                            })
                            .child({
                                let pill_brand = workspace_pill_brand(active_plane);
                                let brand_slug = pill_brand.display_name().to_ascii_lowercase();
                                div()
                                    .debug_selector(move || {
                                        format!("composer-workspace-plane-icon-{brand_slug}")
                                    })
                                    .w(px(BRAND_SM))
                                    .h(px(BRAND_SM))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(render_brand_icon(pill_brand, BRAND_SM, is_dark))
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(if is_scratch && !is_worktree {
                                        t.ink_muted
                                    } else {
                                        t.ink_secondary
                                    })
                                    .child(ws_pill_label),
                            )
                            .when_some(low_quota_token, |pill, (tok, is_limit)| {
                                pill.child(
                                    mono_metric(TYPE_BADGE, if is_limit { t.err } else { t.warn })
                                        .flex_shrink_0()
                                        .child(format!("· {tok}")),
                                )
                            })
                            .when_some(plane_update_token, |pill, tok| {
                                pill.child(
                                    mono_metric(TYPE_BADGE, t.pyrite.alpha(0.85))
                                        .flex_shrink_0()
                                        .child(format!("· ↑ {tok}")),
                                )
                            })
                            .child(icon(
                                if ws_open {
                                    StudioIcon::ChevronUp
                                } else {
                                    StudioIcon::ChevronDown
                                },
                                ICON_XS,
                                t.ink_muted,
                            )),
                    )
                    // Live Working-Tree Diff Pill (+A -D)
                    .when(show_diff_pill, |left| {
                        left.child(
                            div()
                                .id("composer-diff-pill")
                                .relative()
                                .h(px(22.0))
                                .px(px(SPACE_2))
                                .rounded(px(RADIUS_SM))
                                .bg(t.surface)
                                .border_1()
                                .border_color(t.grid_minor)
                                .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                                .cursor_pointer()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_active_popover(None, cx.reduce_motion());
                                    this.bridge.update(cx, |b, cx| {
                                        b.set_inspector_tab(InspectorTab::Changes, cx);
                                    });
                                    cx.notify();
                                }))
                                .when(cfg!(test), |el| {
                                    #[cfg(test)]
                                    {
                                        el.child(
                                            gpui::canvas(
                                                move |b, _, _| {
                                                    hud_diff_pill_sink.borrow_mut().diff_pill =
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
                                        .text_color(t.ok)
                                        .child(format!("+{}", diff_stats.additions)),
                                )
                                .child(
                                    div()
                                        .text_color(t.err)
                                        .child(format!("-{}", diff_stats.deletions)),
                                ),
                        )
                    }),
            )
            // Right cluster: Active Task Peak Pill (visible ONLY when session has todos or active turn)
            .when(show_task_peak, |strip| {
                let count_label = if tasks_inspector_open && has_todos {
                    format!("{}/{}", todo_summary.completed, todo_summary.total)
                } else {
                    format_task_peak_count_label(todo_summary, is_streaming)
                };
                let step_label =
                    (!tasks_inspector_open && !todo_summary.all_completed && has_todos)
                        .then(|| todo_summary.active_title.clone())
                        .flatten();
                strip.child(
                    div()
                        .id("composer-task-peek-pill")
                        .debug_selector(|| "composer-task-peek-pill".into())
                        .relative()
                        .min_w_0()
                        .overflow_hidden()
                        .max_w(if tasks_inspector_open {
                            px(96.0)
                        } else {
                            px(280.0)
                        })
                        .h(px(22.0))
                        .px(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .bg(if tasks_open { t.elevated } else { t.surface })
                        .border_1()
                        .border_color(if tasks_open { t.pyrite } else { t.grid_minor })
                        .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let reduce = cx.reduce_motion();
                            if this.active_popover == Some(ActivePopover::Tasks) {
                                this.set_active_popover(None, reduce);
                            } else {
                                this.set_active_popover(Some(ActivePopover::Tasks), reduce);
                                window.focus(&this.focus_handle, cx);
                            }
                            cx.notify();
                        }))
                        .child(
                            gpui::canvas(
                                move |b, _, _| {
                                    tasks_pill_sink.set(Some(b));
                                    #[cfg(test)]
                                    {
                                        hud_tasks_pill_sink.borrow_mut().tasks_pill = Some(b);
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0()
                            .size_full(),
                        )
                        .child(task_pill_indicator)
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(if todo_summary.all_completed {
                                    t.ok
                                } else {
                                    t.ink_secondary
                                })
                                .child(count_label),
                        )
                        .when_some(step_label, |pill, title| {
                            pill.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(if todo_summary.has_in_progress && is_streaming {
                                        t.ink_bright
                                    } else {
                                        t.ink_muted
                                    })
                                    .child(format!("· {title}")),
                            )
                        })
                        .child(icon(
                            if tasks_open {
                                StudioIcon::ChevronUp
                            } else {
                                StudioIcon::ChevronDown
                            },
                            ICON_XS,
                            t.ink_muted,
                        )),
                )
            })
    }

    pub(super) fn append_tasks_popover(
        &self,
        strip: gpui::Stateful<gpui::Div>,
        t: StudioTheme,
        state: TasksPopover,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let TasksPopover {
            tasks_open,
            show_task_peak,
            has_todos,
            todo_summary,
            anim_opacity,
            is_streaming,
            todos,
            anim_offset_y,
        } = state;
        let tasks_pill_out_check = self.tasks_pill_bounds.clone();
        #[cfg(test)]
        let hud_tasks_pop_sink = self.last_hud_bounds.clone();

        strip
            // Active Task Peak Popover (max_w 340px, max_h 320px, scrollable, direct Stop when running)
            .when(tasks_open && show_task_peak, |strip| {
                let count_label = if has_todos {
                    format!("{}/{}", todo_summary.completed, todo_summary.total)
                } else {
                    "LIVE".to_string()
                };
                let body = div()
                    .id("composer-tasks-popover")
                    .relative()
                    .w(px(340.0))
                    .max_w_full()
                    .max_h(px(320.0))
                    .rounded(px(RADIUS_MD))
                    .bg(t.surface_floating)
                    .border_1()
                    .border_color(t.grid_major)
                    .opacity(anim_opacity)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        if let Some(b) = tasks_pill_out_check.get() {
                            if b.contains(&ev.position) {
                                return;
                            }
                        }
                        if this.active_popover == Some(ActivePopover::Tasks) {
                            this.set_active_popover(None, cx.reduce_motion());
                            cx.notify();
                        }
                    }))
                    .when(cfg!(test), |el| {
                        #[cfg(test)]
                        {
                            let pop_sink = hud_tasks_pop_sink.clone();
                            el.child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        pop_sink.borrow_mut().tasks_popover = Some(b);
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
                    // Header: TASKS · N/M + optional Stop button + Open in Inspector button
                    .child(
                        div()
                            .relative()
                            .h(px(34.0))
                            .px(px(SPACE_3))
                            .flex_shrink_0()
                            .border_b_1()
                            .border_color(t.grid_minor)
                            .bg(t.surface)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .when(cfg!(test), |el| {
                                #[cfg(test)]
                                {
                                    let header_sink = hud_tasks_pop_sink.clone();
                                    el.child(
                                        gpui::canvas(
                                            move |b, _, _| {
                                                header_sink.borrow_mut().tasks_popover_header =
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
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_muted)
                                            .child(if has_todos { "TASKS" } else { "ACTIVE TURN" }),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(if todo_summary.all_completed {
                                                t.ok
                                            } else if !has_todos && is_streaming {
                                                t.pyrite
                                            } else {
                                                t.ink_secondary
                                            })
                                            .child(count_label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .flex_shrink_0()
                                    .when(is_streaming, |hdr| {
                                        hdr.child(
                                            div()
                                                .id("composer-tasks-stop-turn")
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.err_well)
                                                .border_1()
                                                .border_color(t.err.alpha(0.45))
                                                .hover(|s| s.bg(t.tint_err))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_BADGE))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.err)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.stop_active_turn(cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(icon(StudioIcon::Stop, ICON_XS, t.err))
                                                .child("Stop"),
                                        )
                                    })
                                    .when(has_todos, |hdr| {
                                        hdr.child(
                                            div()
                                                .id("composer-tasks-open-inspector")
                                                .debug_selector(|| {
                                                    "composer-tasks-open-inspector".into()
                                                })
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.elevated)
                                                .border_1()
                                                .border_color(t.grid_minor)
                                                .hover(|s| {
                                                    s.bg(t.surface_hover).border_color(t.grid_major)
                                                })
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_BADGE))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.ink_primary)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_active_popover(
                                                        None,
                                                        cx.reduce_motion(),
                                                    );
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.set_inspector_tab(
                                                            InspectorTab::Tasks,
                                                            cx,
                                                        );
                                                    });
                                                    cx.notify();
                                                }))
                                                .child("Open in Inspector")
                                                .child(icon(
                                                    StudioIcon::ArrowRight,
                                                    ICON_XS,
                                                    t.ink_muted,
                                                )),
                                        )
                                    }),
                            ),
                    )
                    // Scrollable checklist reusing InspectorPaneView's exact row language
                    .child(
                        div()
                            .id("composer-tasks-popover-scroll")
                            .w_full()
                            .max_h(px(272.0))
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.task_popover_scroll)
                            .px(px(SPACE_2))
                            .py(px(SPACE_2))
                            .flex()
                            .flex_col()
                            .justify_start()
                            .items_stretch()
                            .gap(px(SPACE_2))
                            .when(!has_todos && is_streaming, |list| {
                                list.child(
                                    div()
                                        .px(px(SPACE_1))
                                        .py(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_muted)
                                        .child("Turn in progress — no plan steps reported yet."),
                                )
                            })
                            .children(todos.iter().enumerate().map(|(idx, todo)| {
                                let row = render_todo_row(
                                    "peek-task",
                                    idx,
                                    todo,
                                    is_streaming,
                                    cx.reduce_motion(),
                                    t,
                                );
                                if idx == 0 {
                                    #[cfg(test)]
                                    let row_sink = hud_tasks_pop_sink.clone();
                                    div()
                                        .relative()
                                        .w_full()
                                        .flex_shrink_0()
                                        .child(row)
                                        .when(cfg!(test), |el| {
                                            #[cfg(test)]
                                            {
                                                el.child(
                                                    gpui::canvas(
                                                        move |b, _, _| {
                                                            row_sink
                                                                .borrow_mut()
                                                                .tasks_popover_first_row = Some(b);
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
                                        .into_any_element()
                                } else {
                                    row
                                }
                            })),
                    );

                strip.child(
                    div()
                        .absolute()
                        .bottom(px(28.0 - anim_offset_y))
                        .right_0()
                        .child(
                            deferred(
                                anchored()
                                    .anchor(Anchor::BottomRight)
                                    .snap_to_window_with_margin(px(8.0))
                                    .child(body),
                            )
                            .priority(30),
                        ),
                )
            })
    }
}
