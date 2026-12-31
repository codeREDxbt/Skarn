use super::*;

impl Render for ComposerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::Composer);
        if self.pending_edit_input_sync {
            self.pending_edit_input_sync = false;
            window.notify_text_input_changed(&self.focus_handle);
        }
        if self.bridge.read(cx).pending_composer_focus {
            self.bridge.update(cx, |b, _| {
                b.pending_composer_focus = false;
            });
            window.focus(&self.focus_handle, cx);
        }
        let t = self.theme(cx);
        let reduce_motion = cx.reduce_motion();
        let is_focused = self.focus_handle.is_focused(window);
        let (
            is_running,
            can_steer,
            active_sid,
            has_text,
            vision_supported,
            work_mode,
            steering_notes,
            queued_prompts,
            queue_paused,
            telemetry,
        ) = self.bridge.read_with(cx, |b, _| {
            (
                b.is_active_turn_running(),
                b.can_steer_active_turn(),
                b.active_session_id.clone(),
                !self.content.trim().is_empty(),
                b.active_model_supports_vision(),
                b.work_mode,
                b.active_steering_notes().to_vec(),
                b.active_queued_prompts().to_vec(),
                b.is_active_queue_paused(),
                b.frame_telemetry.clone(),
            )
        });
        // Drive critically damped SNAPPY popover spring strictly while unsettled (0 idle draws at rest).
        let popover_anim_active = if reduce_motion || self.active_popover.is_none() {
            self.popover_spring.snap_to(1.0);
            self.popover_motion_clock.reset();
            false
        } else {
            let dt = self.popover_motion_clock.tick(cx.background_executor());
            if dt > 0.0 {
                self.popover_spring.step_dt(dt)
            } else {
                !self.popover_spring.is_settled()
            }
        };
        telemetry.set_composer_active(usize::from(popover_anim_active));
        if popover_anim_active {
            window.request_animation_frame();
        } else {
            self.popover_motion_clock.reset();
        }
        let is_editing = self.bridge.read(cx).active_edit_target().is_some();
        let grounding_strip = self.render_workspace_grounding_strip(t, cx);
        let recovery_bar = self.render_recovery_bar(t, cx);
        let edit_pill = self.render_edit_pill(t, cx);
        let reply_pill = self.render_reply_pill(t, cx);
        let queued_prompts_strip = active_sid.and_then(|sid| {
            self.render_queued_prompts_strip(t, sid, queued_prompts, queue_paused, can_steer, cx)
        });
        let has_images = !self.pending_images.is_empty();
        let has_files = !self.pending_files.is_empty();
        let has_snippets = !self.pending_snippets.is_empty();
        let vision_blocked = has_images && !vision_supported;
        let can_send = (has_text || has_images || has_files || has_snippets) && !vision_blocked;
        let dynamic_placeholder: SharedString = if is_running {
            if can_steer {
                "Steer now (Enter) or queue follow-up (Ctrl+Enter)…".into()
            } else {
                "Queue follow-up prompt (Enter)… (Esc stops)".into()
            }
        } else if work_mode == ComposerWorkMode::Plan {
            if self.compact {
                "Describe goal to plan… (Shift+Tab Build)".into()
            } else {
                "Describe what to plan… read-only exploration (Shift+Tab for Build)".into()
            }
        } else {
            self.placeholder.clone()
        };
        let model_picker = self.render_model_picker(window, cx);
        let context_indicator = self.render_context_indicator(cx);
        let permission_mode_picker = self.render_permission_mode_picker(t, cx);
        let mention_popover = self.render_mention_popover(t, cx);
        let slash_popover = self.render_slash_popover(t, cx);
        let pending_image_tray = self.render_pending_image_tray(t, cx);
        let pending_file_tray = self.render_pending_file_tray(t, cx);
        let pending_snippet_tray = self.render_pending_snippet_tray(t, cx);

        let menu_el = self.context_menu.clone();
        #[cfg(test)]
        let card_bounds_sink = self.last_footer_bounds.clone();
        #[cfg(test)]
        let input_bounds_sink = self.last_footer_bounds.clone();
        #[cfg(test)]
        let row_bounds_sink = self.last_footer_bounds.clone();
        #[cfg(test)]
        let attach_bounds_sink = self.last_footer_bounds.clone();
        #[cfg(test)]
        let send_bounds_sink = self.last_footer_bounds.clone();

        let outer_px = if self.compact { 10.0 } else { 24.0 };
        let outer_pb = if self.compact { 10.0 } else { 16.0 };
        let card_pad = if self.compact { 8.0 } else { 10.0 };

        div()
            .id("composer-root")
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .bg(t.ground)
            .px(px(outer_px))
            .pb(px(outer_pb))
            .pt(px(SPACE_2))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(SPACE_2))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .when(vision_blocked, |el| {
                el.child(
                    div().w_full().max_w(px(820.0)).child(StudioCallout::render(
                        t,
                        CalloutTone::Warn,
                        "Selected model does not support images — switch to a vision model or remove attachments",
                        None,
                        None,
                    )),
                )
            })
            .child(
                div()
                    .id("composer-card")
                    .debug_selector(|| "composer-card".to_string())
                    .w_full()
                    .min_w_0()
                    .max_w(px(820.0))
                    .overflow_hidden()
                    .rounded(px(RADIUS_MD))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(if self.is_drag_over || is_focused {
                        t.pyrite
                    } else {
                        t.grid_major
                    })
                    .drag_over::<ExternalPaths>(move |style, _, _, _| {
                        style.border_color(t.pyrite)
                    })
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        this.is_drag_over = false;
                        this.attach_paths(paths.0.to_vec(), cx);
                    }))
                    .p(px(card_pad))
                    .flex()
                    .flex_col()
                    .child(grounding_strip)
                    .gap(px(SPACE_2))
                    .relative()
                    .when(cfg!(test), |el| {
                        #[cfg(test)]
                        {
                            el.child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        card_bounds_sink.borrow_mut().card = Some(b);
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
                    .when_some(mention_popover, |el, pop| el.child(pop))
                    .when_some(slash_popover, |el, pop| el.child(pop))
                    .when_some(pending_image_tray, |el, tray| el.child(tray))
                    .when_some(pending_file_tray, |el, tray| el.child(tray))
                    .when_some(pending_snippet_tray, |el, tray| el.child(tray))
                    // Quiet grounding strip: Build / Plan mode toggle + queued steering chips
                    .child(
                        div()
                            .id("composer-mode-steering-strip")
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
                                    .max_w_full()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .id("composer-work-mode-pill")
                                            .h(px(20.0))
                                            .px(px(SPACE_2))
                                            .rounded(px(RADIUS_2))
                                            .bg(if work_mode == ComposerWorkMode::Plan {
                                                t.tint_accent
                                            } else {
                                                t.surface
                                            })
                                            .border_1()
                                            .border_color(if work_mode == ComposerWorkMode::Plan {
                                                t.pyrite
                                            } else {
                                                t.grid_minor
                                            })
                                            .hover(|s| s.border_color(t.grid_major))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.bridge
                                                    .update(cx, |b, cx| b.toggle_work_mode(cx));
                                            }))
                                            .child(icon(
                                                if work_mode == ComposerWorkMode::Plan {
                                                    StudioIcon::Shield
                                                } else {
                                                    StudioIcon::Code
                                                },
                                                ICON_XS,
                                                if work_mode == ComposerWorkMode::Plan {
                                                    t.pyrite
                                                } else {
                                                    t.ink_muted
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(
                                                        if work_mode == ComposerWorkMode::Plan {
                                                            t.pyrite
                                                        } else {
                                                            t.ink_secondary
                                                        },
                                                    )
                                                    .child(work_mode.label()),
                                            ),
                                    )
                                    .child(permission_mode_picker)
                                    .when(!self.compact, |row| {
                                        row.child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child(if work_mode == ComposerWorkMode::Plan {
                                                    "Plan (read-only) · Shift+Tab Build"
                                                } else {
                                                    "Read/write per permission · Shift+Tab Plan"
                                                }),
                                        )
                                    }),
                            )
                            .when(is_running, |strip| {
                                strip.child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.pyrite)
                                        .child(if can_steer {
                                            "Enter steer · Ctrl+Enter queue · Esc stop"
                                        } else {
                                            "Enter queue · Esc stop"
                                        }),
                                )
                            }),
                    )
                    // Mid-flight queued steering note chips
                    .when(!steering_notes.is_empty(), |card| {
                        card.child(
                            div()
                                .id("composer-steering-chips")
                                .w_full()
                                .flex()
                                .flex_wrap()
                                .gap(px(SPACE_1))
                                .children(steering_notes.into_iter().enumerate().map(
                                    |(idx, note)| {
                                        let note_id = note.id.clone();
                                        let has_reply = note.has_reply();
                                        div()
                                            .id(("steering-chip", idx))
                                            .max_w_full()
                                            .min_w_0()
                                            .h(px(CONTROL_H_XS))
                                            .pl(px(SPACE_2))
                                            .pr(px(SPACE_1))
                                            .rounded(px(RADIUS_2))
                                            .bg(t.tint_accent)
                                            .border_1()
                                            .border_color(t.pyrite.alpha(0.55))
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.pyrite)
                                                    .child("STEER"),
                                            )
                                            .when(has_reply, |chip| {
                                                chip.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(SPACE_HALF))
                                                        .child(icon(
                                                            StudioIcon::Undo,
                                                            ICON_XS,
                                                            t.pyrite,
                                                        ))
                                                        .child(
                                                            mono_label(TYPE_BADGE, t.pyrite)
                                                                .child("Reply"),
                                                        ),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .max_w(px(260.0))
                                                    .truncate()
                                                    .text_size(px(TYPE_META))
                                                    .text_color(t.ink_primary)
                                                    .child(note.text),
                                            )
                                            .child(
                                                div()
                                                    .id(("steering-chip-cancel", idx))
                                                    .w(px(20.0))
                                                    .h(px(20.0))
                                                    .flex_shrink_0()
                                                    .rounded(px(RADIUS_2))
                                                    .tooltip(studio_tooltip(
                                                        t,
                                                        "Remove queued steering note",
                                                    ))
                                                    .hover(|s| s.bg(t.err_well))
                                                    .active(|s| s.bg(t.tint_err))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.bridge.update(cx, |b, cx| {
                                                            b.cancel_steering_note(&note_id, cx);
                                                        });
                                                    }))
                                                    .child(icon(
                                                        StudioIcon::Close,
                                                        ICON_XS,
                                                        t.ink_secondary,
                                                    )),
                                            )
                                    },
                                )),
                        )
                    })
                    .when_some(queued_prompts_strip, |card, strip| card.child(strip))
                    .when_some(recovery_bar, |card, bar| card.child(bar))
                    .when_some(edit_pill, |card, pill| card.child(pill))
                    .when_some(reply_pill, |card, pill| card.child(pill))
                    // Multi-line input trough (auto-grow 44px..=180px, wheel-scrollable, clipped)
                    .child(
                        div()
                            .id("composer-input-area")
                            .relative()
                            .key_context("Composer")
                            .track_focus(&self.focus_handle)
                            .cursor(CursorStyle::IBeam)
                            .on_action(cx.listener(Self::send_prompt))
                            .on_action(cx.listener(Self::queue_prompt))
                            .on_action(cx.listener(Self::accept_completion))
                            .on_action(cx.listener(Self::toggle_work_mode))
                            .on_action(cx.listener(Self::insert_newline))
                            .on_action(cx.listener(Self::cancel_turn))
                            .on_action(cx.listener(Self::backspace))
                            .on_action(cx.listener(Self::delete))
                            .on_action(cx.listener(Self::left))
                            .on_action(cx.listener(Self::right))
                            .on_action(cx.listener(Self::up))
                            .on_action(cx.listener(Self::down))
                            .on_action(cx.listener(Self::select_left))
                            .on_action(cx.listener(Self::select_right))
                            .on_action(cx.listener(Self::select_all))
                            .on_action(cx.listener(Self::home))
                            .on_action(cx.listener(Self::end))
                            .on_action(cx.listener(Self::paste))
                            .on_action(cx.listener(Self::paste_raw))
                            .on_action(cx.listener(Self::undo))
                            .on_action(cx.listener(Self::copy))
                            .on_action(cx.listener(Self::cut))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(Self::open_context_menu),
                            )
                            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
                            .on_mouse_move(cx.listener(Self::on_mouse_move))
                            .on_scroll(cx.listener(Self::on_scroll_wheel))
                            .w_full()
                            .min_w_0()
                            .min_h(px(COMPOSER_MIN_INPUT_HEIGHT_PX))
                            .max_h(px(COMPOSER_MAX_INPUT_HEIGHT_PX))
                            .overflow_hidden()
                            .px(px(SPACE_2))
                            .py(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(t.well)
                            .text_size(px(TYPE_BODY))
                            .line_height(lh_ui(TYPE_BODY))
                            .when(cfg!(test), |el| {
                                #[cfg(test)]
                                {
                                    el.child(
                                        gpui::canvas(
                                            move |b, _, _| {
                                                input_bounds_sink.borrow_mut().input_area = Some(b);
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
                                    .overflow_hidden()
                                    .child(ComposerTextElement {
                                        composer: cx.entity().clone(),
                                        placeholder: dynamic_placeholder,
                                    }),
                            ),
                    )
                    .when_some(menu_el, |card, menu| card.child(menu))
                    // Strict non-overlapping single-row footer bar
                    .child(
                        div()
                            .id("composer-footer-row")
                            .relative()
                            .w_full()
                            .min_w_0()
                            .min_h(px(30.0))
                            .flex()
                            .flex_row()
                            .when(self.compact, |el| el.flex_wrap())
                            .when(!self.compact, |el| el.flex_nowrap())
                            .items_center()
                            .justify_between()
                            .gap(px(if self.compact { 4.0 } else { 6.0 }))
                            .when(cfg!(test), |el| {
                                #[cfg(test)]
                                {
                                    el.child(
                                        gpui::canvas(
                                            move |b, _, _| {
                                                row_bounds_sink.borrow_mut().row = Some(b);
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
                                    .flex_row()
                                    .when(self.compact, |el| el.flex_wrap())
                                    .when(!self.compact, |el| el.flex_nowrap())
                                    .items_center()
                                    .gap(px(if self.compact { 4.0 } else { 6.0 }))
                                    .flex_1()
                                    .min_w_0()
                                    .child(model_picker)
                                    .child(context_indicator),
                            )
                            .child(
                                div()
                                    .id("composer-attach-image-btn")
                                    .relative()
                                    .w(px(28.0))
                                    .h(px(28.0))
                                    .flex_shrink_0()
                                    .rounded(px(RADIUS_SM))
                                    .tooltip(studio_tooltip(t, "Attach files or images (or paste Ctrl+V)"))
                                    .hover(|s| s.bg(t.surface_hover))
                                    .active(|s| s.bg(t.surface_active))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_image_picker(cx);
                                    }))
                                    .when(cfg!(test), |el| {
                                        #[cfg(test)]
                                        {
                                            let s = attach_bounds_sink.clone();
                                            el.child(
                                                gpui::canvas(
                                                    move |b, _, _| {
                                                        s.borrow_mut().attach = Some(b);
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
                                    .child(icon(
                                        StudioIcon::Image,
                                        ICON_MD,
                                        if has_images || has_files {
                                            t.pyrite
                                        } else {
                                            t.ink_secondary
                                        },
                                    )),
                            )
                            .when(is_running, |row| {
                                row.child(
                                    div()
                                        .flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .when(can_send, |grp| {
                                            grp.child(
                                                div()
                                                    .id("composer-queue-btn")
                                                    .debug_selector(|| {
                                                        "composer-queue-btn".to_string()
                                                    })
                                                    .h(px(CONTROL_H_MD))
                                                    .px(px(if self.compact {
                                                        SPACE_1
                                                    } else {
                                                        SPACE_2
                                                    }))
                                                    .flex_shrink_0()
                                                    .rounded(px(RADIUS_SM))
                                                    .bg(t.surface)
                                                    .border_1()
                                                    .border_color(t.grid_major)
                                                    .tooltip(studio_tooltip(
                                                        t,
                                                        if can_steer {
                                                            "Queue follow-up (Ctrl+Enter)"
                                                        } else {
                                                            "Queue follow-up (Enter)"
                                                        },
                                                    ))
                                                    .hover(|s| s.bg(t.surface_hover))
                                                    .active(|s| s.bg(t.surface_active))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(SPACE_1))
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.enqueue_current_prompt(window, cx);
                                                    }))
                                                    .child(icon(
                                                        StudioIcon::Plus,
                                                        ICON_XS,
                                                        t.ink_primary,
                                                    ))
                                                    .when(!self.compact, |btn| {
                                                        btn.child(
                                                            div()
                                                                .text_size(px(TYPE_META))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(t.ink_primary)
                                                                .child("Queue"),
                                                        )
                                                    }),
                                            )
                                        })
                                        .when(can_send && can_steer, |grp| {
                                            grp.child(
                                                div()
                                                    .id("composer-steer-btn")
                                                    .debug_selector(|| {
                                                        "composer-steer-btn".to_string()
                                                    })
                                                    .w(px(CONTROL_H_MD))
                                                    .h(px(CONTROL_H_MD))
                                                    .flex_shrink_0()
                                                    .rounded(px(RADIUS_SM))
                                                    .bg(t.pyrite)
                                                    .border_1()
                                                    .border_color(t.pyrite)
                                                    .tooltip(studio_tooltip(
                                                        t,
                                                        "Steer active turn (Enter)",
                                                    ))
                                                    .hover(|s| s.opacity(0.92))
                                                    .active(|s| s.opacity(0.82))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.submit_current_prompt(window, cx);
                                                    }))
                                                    .child(icon(
                                                        StudioIcon::Send,
                                                        ICON_SM,
                                                        t.pyrite_ink,
                                                    )),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id("composer-stop-btn")
                                                .relative()
                                                .w(px(CONTROL_H_MD))
                                                .h(px(CONTROL_H_MD))
                                                .flex_shrink_0()
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.err_well)
                                                .border_1()
                                                .border_color(t.err)
                                                .tooltip(studio_tooltip(t, "Stop turn (Esc)"))
                                                .hover(|s| s.opacity(0.9))
                                                .active(|s| s.opacity(0.8))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.bridge
                                                        .update(cx, |b, cx| b.stop_active_turn(cx));
                                                }))
                                                .when(cfg!(test), |el| {
                                                    #[cfg(test)]
                                                    {
                                                        let s = send_bounds_sink.clone();
                                                        el.child(
                                                            gpui::canvas(
                                                                move |b, _, _| {
                                                                    s.borrow_mut().send = Some(b);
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
                                                .child(icon(StudioIcon::Stop, ICON_SM, t.err)),
                                        ),
                                )
                            })
                            .when(!is_running, |row| {
                                row.child(
                                    div()
                                        .id("composer-send-btn")
                                        .relative()
                                        .h(px(28.0))
                                        .when(is_editing && !self.compact, |btn| {
                                            btn.px(px(SPACE_2))
                                        })
                                        .when(!(is_editing && !self.compact), |btn| {
                                            btn.w(px(28.0))
                                        })
                                        .flex_shrink_0()
                                        .rounded(px(RADIUS_SM))
                                        .bg(if can_send { t.pyrite } else { t.surface_3 })
                                        .border_1()
                                        .border_color(if can_send {
                                            t.pyrite
                                        } else {
                                            t.grid_minor
                                        })
                                        .tooltip(studio_tooltip(
                                            t,
                                            if is_editing {
                                                "Save & Resend (Enter)"
                                            } else {
                                                "Send message (Enter)"
                                            },
                                        ))
                                        .when(can_send, |btn| {
                                            btn.hover(|s| s.opacity(0.92))
                                                .active(|s| s.opacity(0.82))
                                                .cursor_pointer()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(SPACE_1))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_current_prompt(window, cx);
                                        }))
                                        .when(cfg!(test), |el| {
                                            #[cfg(test)]
                                            {
                                                let s = send_bounds_sink.clone();
                                                el.child(
                                                    gpui::canvas(
                                                        move |b, _, _| {
                                                            s.borrow_mut().send = Some(b);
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
                                        .child(icon(
                                            StudioIcon::Send,
                                            ICON_SM,
                                            if can_send {
                                                t.pyrite_ink
                                            } else {
                                                t.ink_disabled
                                            },
                                        ))
                                        .when(is_editing && !self.compact, |btn| {
                                            btn.child(
                                                div()
                                                    .text_size(px(TYPE_META))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if can_send {
                                                        t.pyrite_ink
                                                    } else {
                                                        t.ink_disabled
                                                    })
                                                    .child("Save & Resend"),
                                            )
                                        }),
                                )
                            }),
                    ),
            )
    }
}
