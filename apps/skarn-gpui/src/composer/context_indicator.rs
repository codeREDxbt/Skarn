use super::*;

impl ComposerView {
    pub(super) fn render_context_indicator(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let open = self.active_popover == Some(ActivePopover::Context);
        let (metrics, model_label) = self.bridge.read_with(cx, |b, _| {
            (
                b.active_context_metrics(),
                b.active_model_ref()
                    .map(|m| m.display_name.clone())
                    .or_else(|| b.effective_model_id()),
            )
        });
        let tone_color = match metrics.tone {
            ContextTone::Neutral => t.ink_secondary,
            ContextTone::Warn => t.warn,
            ContextTone::Danger => t.err,
        };
        let window_denom = metrics.context_window.max(1) as f32;
        let fill_pct = if metrics.context_window > 0 {
            ((metrics.used_tokens as f32) / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let can_compact = metrics.can_compact;

        let indicator_color = if metrics.tone == ContextTone::Neutral {
            t.pyrite
        } else {
            tone_color
        };

        let header_readout = if metrics.used_tokens == 0 && metrics.context_window == 0 {
            "No tokens used yet".to_string()
        } else {
            metrics.header_summary.clone()
        };

        let has_overhead = metrics.system_and_rules_tokens > 0 || metrics.tools_tokens > 0;
        let seg_sys_ratio = if metrics.context_window > 0 && metrics.used_tokens > 0 {
            (metrics.system_and_rules_tokens as f32 / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let seg_tools_ratio = if metrics.context_window > 0 && metrics.used_tokens > 0 {
            (metrics.tools_tokens as f32 / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let seg_msgs_ratio = if metrics.context_window > 0 && metrics.used_tokens > 0 {
            (metrics.messages_tokens as f32 / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let seg_att_ratio = if metrics.context_window > 0 && metrics.used_tokens > 0 {
            (metrics.attachments_tokens as f32 / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let sys_rules_label = if metrics.system_and_rules_tokens > 0 || has_overhead {
            "System & rules (~est.)"
        } else {
            "System & rules"
        };
        let sys_rules_val = if metrics.system_and_rules_tokens > 0 {
            format_compact_tokens(metrics.system_and_rules_tokens)
        } else {
            "—".to_string()
        };
        let tools_label = if metrics.tools_tokens > 0 || has_overhead {
            "Tools & MCP (~est.)"
        } else {
            "Tools & MCP"
        };
        let tools_val = if metrics.tools_tokens > 0 {
            format_compact_tokens(metrics.tools_tokens)
        } else {
            "—".to_string()
        };
        let conversation_label = if metrics.is_estimated && metrics.messages_tokens > 0 {
            "Conversation (~est.)"
        } else {
            "Conversation"
        };
        let remaining_val = if metrics.context_window > 0 {
            format_compact_tokens(metrics.free_space_tokens)
        } else {
            "—".to_string()
        };

        let context_pill_sink = self.context_pill_bounds.clone();
        let context_pill_out_check = self.context_pill_bounds.clone();

        #[cfg(test)]
        let bounds_sink = self.last_footer_bounds.clone();

        div()
            .id("composer-context-root")
            .relative()
            .h(px(CONTROL_H_MD))
            .flex_shrink_0()
            .child(
                div()
                    .id("composer-context-trigger")
                    .debug_selector(|| "composer-context-trigger".to_string())
                    .relative()
                    .h(px(CONTROL_H_MD))
                    .px(px(if self.compact { 4.0 } else { 8.0 }))
                    .rounded(px(RADIUS_SM))
                    .bg(if open { t.surface_3 } else { t.surface })
                    .border_1()
                    .border_color(if open { t.pyrite } else { t.grid_minor })
                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                    .cursor_pointer()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(SPACE_1))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let reduce = cx.reduce_motion();
                        let next = if this.active_popover == Some(ActivePopover::Context) {
                            None
                        } else {
                            window.focus(&this.focus_handle, cx);
                            Some(ActivePopover::Context)
                        };
                        this.set_active_popover(next, reduce);
                        cx.notify();
                    }))
                    .child(
                        gpui::canvas(
                            move |b, _, _| {
                                context_pill_sink.set(Some(b));
                                #[cfg(test)]
                                {
                                    bounds_sink.borrow_mut().context = Some(b);
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    // Compact 12px mineral ring gauge (tokenized pill radius)
                    .child(
                        div()
                            .w(px(12.0))
                            .h(px(12.0))
                            .rounded(px(RADIUS_PILL))
                            .border_2()
                            .border_color(if metrics.used_tokens > 0 {
                                indicator_color
                            } else {
                                t.grid_major
                            })
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(fill_pct > 0.15, |ring| {
                                let core_sz = (2.0 + fill_pct * 4.0).clamp(2.0, 6.0);
                                ring.child(
                                    div()
                                        .w(px(core_sz))
                                        .h(px(core_sz))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(indicator_color),
                                )
                            }),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_META))
                            .text_color(if metrics.used_tokens == 0 {
                                t.ink_muted
                            } else {
                                tone_color
                            })
                            .child(if metrics.used_tokens == 0 {
                                "—".to_string()
                            } else if metrics.context_window == 0 {
                                format_compact_tokens(metrics.used_tokens)
                            } else {
                                format!("{}%", metrics.percent_rounded)
                            }),
                    ),
            )
            .when(open, |el| {
                let body = div()
                    .id("composer-context-popover-body")
                    .debug_selector(|| "composer-context-popover".to_string())
                    .w_full()
                    .p(px(SPACE_1))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_3))
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        if context_pill_out_check
                            .get()
                            .is_some_and(|b| b.contains(&ev.position))
                        {
                            return;
                        }
                        this.set_active_popover(None, cx.reduce_motion());
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(TYPE_UI))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child("Context budget"),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(TYPE_META))
                                            .text_color(if metrics.used_tokens == 0 {
                                                t.ink_muted
                                            } else {
                                                tone_color
                                            })
                                            .child(header_readout),
                                    ),
                            )
                            .when_some(model_label, |hdr, label| {
                                hdr.child(
                                    div()
                                        .truncate()
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_muted)
                                        .child(label),
                                )
                            }),
                    )
                    // Thin matte segmented proportional usage bar
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(t.well)
                            .border_1()
                            .border_color(t.grid_minor)
                            .overflow_hidden()
                            .flex()
                            .when(seg_sys_ratio > 0.0, |bar| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(seg_sys_ratio))
                                        .min_w(px(2.0))
                                        .bg(t.info),
                                )
                            })
                            .when(seg_tools_ratio > 0.0, |bar| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(seg_tools_ratio))
                                        .min_w(px(2.0))
                                        .bg(t.ink_secondary),
                                )
                            })
                            .when(seg_msgs_ratio > 0.0, |bar| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(seg_msgs_ratio))
                                        .min_w(px(2.0))
                                        .bg(indicator_color),
                                )
                            })
                            .when(seg_att_ratio > 0.0, |bar| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(seg_att_ratio))
                                        .min_w(px(2.0))
                                        .bg(t.ok),
                                )
                            }),
                    )
                    // Honest tabular breakdown rows
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(self.breakdown_row(sys_rules_label, sys_rules_val, t.info, cx))
                            .child(self.breakdown_row(tools_label, tools_val, t.ink_secondary, cx))
                            .child(self.breakdown_row(
                                conversation_label,
                                format_compact_tokens(metrics.messages_tokens),
                                indicator_color,
                                cx,
                            ))
                            .when(metrics.attachments_tokens > 0, |rows| {
                                let att_label = if metrics.is_estimated {
                                    "Attachments (~est.)"
                                } else {
                                    "Attachments"
                                };
                                rows.child(self.breakdown_row(
                                    att_label,
                                    format_compact_tokens(metrics.attachments_tokens),
                                    t.ok,
                                    cx,
                                ))
                            })
                            .child(self.breakdown_row(
                                "Remaining",
                                remaining_val,
                                t.grid_intersect,
                                cx,
                            ))
                            .when(metrics.subagent_count > 0, |rows| {
                                rows.child(
                                    div()
                                        .mt(px(SPACE_1))
                                        .pt(px(SPACE_2))
                                        .border_t_1()
                                        .border_color(t.grid_minor)
                                        .flex()
                                        .flex_col()
                                        .gap(px(SPACE_1))
                                        .child(self.breakdown_row(
                                            "Main thread",
                                            format_compact_tokens(metrics.main_thread_tokens),
                                            indicator_color,
                                            cx,
                                        ))
                                        .child(self.breakdown_row(
                                            &format!(
                                                "Subagents ({}) offloaded",
                                                metrics.subagent_count
                                            ),
                                            format_compact_tokens(
                                                metrics.subagent_offloaded_tokens,
                                            ),
                                            t.info,
                                            cx,
                                        )),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pt(px(SPACE_2))
                            .border_t_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                mono_metric(TYPE_META, t.ink_muted)
                                    .min_w_0()
                                    .flex_1()
                                    .child(if metrics.context_window > 0 {
                                        format!("Auto-compacts at {}%", metrics.threshold_pct)
                                    } else {
                                        "Context ceiling unknown".to_string()
                                    }),
                            )
                            .child(
                                div()
                                    .id("context-compact-btn")
                                    .h(px(26.0))
                                    .px(px(SPACE_3))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if can_compact { t.surface_3 } else { t.surface })
                                    .border_1()
                                    .border_color(if can_compact {
                                        t.grid_major
                                    } else {
                                        t.grid_minor
                                    })
                                    .when(can_compact, |btn| {
                                        btn.hover(|s| s.bg(t.surface_hover))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.bridge.update(cx, |b, cx| {
                                                    b.compact_active_context(cx);
                                                });
                                                this.set_active_popover(None, cx.reduce_motion());
                                                cx.notify();
                                            }))
                                    })
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if can_compact {
                                        t.ink_bright
                                    } else {
                                        t.ink_disabled
                                    })
                                    .child("Compact context"),
                            ),
                    )
                    .into_any_element();

                el.child(div().absolute().top_0().right_0().mt(px(-6.0)).child(
                    StudioPopover::render(
                        "composer-context-popover",
                        t,
                        Anchor::BottomRight,
                        304.0,
                        cx.reduce_motion(),
                        body,
                    ),
                ))
            })
    }

    fn breakdown_row(
        &self,
        label: &str,
        value: String,
        swatch: gpui::Rgba,
        cx: &App,
    ) -> impl IntoElement {
        let t = self.theme(cx);
        div()
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(TYPE_META))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .text_color(t.ink_secondary)
                    .child(div().w(px(7.0)).h(px(7.0)).rounded(px(RADIUS_1)).bg(swatch))
                    .child(label.to_string()),
            )
            .child(
                div()
                    .font_family(FONT_MONO)
                    .font_features(tabular_nums())
                    .text_color(t.ink_primary)
                    .child(value),
            )
    }
}
