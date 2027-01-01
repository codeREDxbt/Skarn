use super::*;

impl Render for TranscriptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::Transcript);
        #[cfg(test)]
        {
            self.render_count += 1;
        }
        self.advance_motion(window, cx);
        let t = self.theme(cx);
        let (_, mode, items) = self.current_items(cx);
        let (has_provider, launch_info, ws_root, tree_rev, session_id) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.has_configured_provider(),
                    b.active_session_launch_state(),
                    b.bootstrap.workspace.root.clone(),
                    b.file_tree_revision,
                    b.active_session_id.as_ref().map(|s| s.as_str().to_string()),
                )
            });
        self.file_resolve_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sync_root(ws_root.clone(), tree_rev);
        self.sync_workspace_image_cache(ws_root, tree_rev, session_id, window);
        self.live_follow_shared.set(self.live_follow);
        let reduce_motion = self.motion_reduce;

        if items.is_empty() && launch_info.is_none() {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(t.ground)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(SPACE_3))
                .px(px(SPACE_6))
                .child(icon(StudioIcon::Emblem, ICON_XL, t.pyrite))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .text_size(px(TYPE_HEADING))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.ink_bright)
                                .child("Skarn"),
                        )
                        .child(
                            div()
                                .text_size(px(TYPE_COMPACT))
                                .text_color(t.ink_secondary)
                                .child(
                                    "Ask anything or start an agent task in the composer below.",
                                ),
                        ),
                )
                .when(!has_provider, |el| {
                    el.child(
                        div().w_full().max_w(px(540.0)).child(StudioCallout::render(
                            t,
                            CalloutTone::Accent,
                            "No AI provider configured",
                            Some(crate::settings_modal::SETTINGS_PROVIDERS_KEY_NOTE.into()),
                            Some(
                                StudioButton::new(
                                    "onboarding-configure-provider",
                                    "Configure Provider",
                                    t,
                                    ButtonVariant::Accent,
                                    Some(StudioIcon::Settings),
                                    false,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bridge.update(cx, |b, cx| {
                                        b.open_settings(SettingsTab::Providers, cx);
                                    });
                                }))
                                .into_any_element(),
                            ),
                        )),
                    )
                })
                .into_any_element();
        }

        let max_offset = self.list_state.max_offset_for_scrollbar().y;
        let current_offset = -self.list_state.scroll_px_offset_for_scrollbar().y;
        let viewport_height = self.list_state.viewport_bounds().size.height;
        let show_scrollbar = max_offset > px(1.0) && viewport_height > px(0.0);
        let dist_from_bottom = (f32::from(max_offset) - f32::from(current_offset)).max(0.0);
        // Never auto-re-engage `FollowMode::Tail` inside `render()`: streaming
        // deltas, timer ticks, and pre-layout scroll offsets can momentarily
        // report `dist_from_bottom <= 24.0` after the user scrolled upward.
        let show_jump_pill = show_scrollbar && !self.live_follow && dist_from_bottom > 24.0;
        let list_for_scrollbar = self.list_state.clone();
        let live_follow_for_scrollbar = self.live_follow_shared.clone();
        let last_sb_state = self.last_scrollbar_state.clone();
        let last_sb_geom = self.last_painted_scrollbar.clone();

        let list_entity = cx.entity().clone();
        let items_for_render = items;

        let search_open = self.search_open;
        let search_bar = search_open.then(|| self.render_search_bar(t, cx));
        let answered_receipts = self.bridge.read_with(cx, |b, _| {
            b.active_session_id
                .as_ref()
                .map(|sid| b.answered_questions_for_session(sid).to_vec())
                .unwrap_or_default()
        });

        let menu_el = self.context_menu.clone();
        let show_copied_selection = self.copied_key.as_deref() == Some("selection");
        self.selectable_registry.clear();
        div()
            .id("transcript-viewport-root")
            .key_context("Transcript")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_clear_selection))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(Self::on_transcript_mouse_down),
            )
            .on_mouse_move(cx.listener(Self::on_transcript_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_transcript_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_transcript_mouse_up))
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.ground)
            .flex()
            .flex_row()
            .overflow_hidden()
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _window, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(20.0)).y);
                if dy > 0.5 {
                    // User manually scrolled upward: detach permanently from tail
                    // (`FollowMode::Normal`) until they explicitly scroll back down,
                    // click Jump to latest, switch sessions, or send a new message.
                    this.last_scroll_was_down.set(false);
                    this.wheel_pending_tail_reengage = false;
                    if !this.wheel_scroll_spring.is_settled() {
                        this.wheel_scroll_spring.snap_to(0.0);
                        this.last_wheel_applied = 0.0;
                    }
                    if this.live_follow {
                        this.live_follow = false;
                        this.list_state.set_follow_mode(FollowMode::Normal);
                        #[cfg(test)]
                        {
                            this.notify_count += 1;
                        }
                        cx.notify();
                    }
                } else if dy < -0.5 {
                    this.last_scroll_was_down.set(true);
                    if this.distance_from_bottom() <= 24.0 && !this.live_follow {
                        this.live_follow = true;
                        this.list_state.set_follow_mode(FollowMode::Tail);
                        #[cfg(test)]
                        {
                            this.notify_count += 1;
                        }
                        cx.notify();
                    }
                }
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        list(self.list_state.clone(), move |ix, _window, cx| {
                            let Some(item) = items_for_render.get(ix) else {
                                return div().into_any_element();
                            };
                            list_entity
                                .update(cx, |view, cx| view.render_item(ix, item, mode, t, cx))
                        })
                        .flex_1()
                        .min_h_0()
                        .w_full(),
                    )
                    .when_some(launch_info.clone(), |col, (plane, launch)| {
                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(launch.started_at_ms);
                        let elapsed = elapsed_secs_since_ms(launch.started_at_ms, now_ms);
                        let title = launch_title(&plane);
                        let meta = format_launch_meta(launch.stage, elapsed);
                        let phase_secs = self.launch_phase_secs;
                        col.child(
                            div()
                                .id("transcript-agent-launch-row")
                                .debug_selector(|| "transcript-agent-launch-row".into())
                                .w_full()
                                .flex_shrink_0()
                                .px(px(SPACE_5))
                                .py(px(SPACE_1))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(px(760.0))
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_2))
                                                .child(AgentLaunchEmblem::render(
                                                    "transcript-launch",
                                                    plane.kind,
                                                    t,
                                                    14.0,
                                                    phase_secs,
                                                    reduce_motion,
                                                ))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(SPACE_2))
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .text_size(px(TYPE_META))
                                                                .font_weight(FontWeight::NORMAL)
                                                                .text_color(t.ink_secondary)
                                                                .truncate()
                                                                .child(title),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .whitespace_nowrap()
                                                                .font_family(FONT_MONO)
                                                                .font_features(tabular_nums())
                                                                .text_size(px(TYPE_BADGE))
                                                                .text_color(t.ink_muted)
                                                                .child(meta),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id("transcript-launch-stop-btn")
                                                .debug_selector(|| {
                                                    "transcript-launch-stop-btn".into()
                                                })
                                                .flex_shrink_0()
                                                .whitespace_nowrap()
                                                .h(px(20.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_2))
                                                .hover(|s| {
                                                    s.bg(t.surface_hover).text_color(t.ink_primary)
                                                })
                                                .active(|s| s.bg(t.surface_active))
                                                .tooltip(studio_tooltip(t, "Stop (Esc)"))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.stop_active_turn(cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(icon(StudioIcon::Stop, ICON_XS, t.ink_muted))
                                                .child("Stop"),
                                        ),
                                ),
                        )
                    })
                    // Discrete mouse-wheel (`ScrollDelta::Lines`) smoothing interceptor.
                    // Painted immediately after `list(...)` so in reverse Bubble order it runs
                    // BEFORE `list`'s own scroll handler, while running AFTER overlays/receipts
                    // painted later. Trackpad `ScrollDelta::Pixels` gestures pass straight through.
                    .child({
                        let weak_wheel = cx.weak_entity();
                        let think_scroll = self.expanded_thinking_scroll.clone();
                        canvas(
                            |bounds, window, _| {
                                window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
                            },
                            move |_bounds, hitbox, window, _cx| {
                                let weak = weak_wheel.clone();
                                let think_scroll = think_scroll.clone();
                                window.on_mouse_event(
                                    move |ev: &ScrollEvent, phase, window, cx| {
                                        if phase != DispatchPhase::Bubble
                                            || !hitbox.should_handle_scroll(window)
                                            || cx.reduce_motion()
                                            || ev.modifiers.control
                                            || ev.modifiers.platform
                                        {
                                            return;
                                        }
                                        let ScrollDelta::Lines(pt) = ev.delta else {
                                            return;
                                        };
                                        if pt.y.abs() <= f32::EPSILON || pt.x.abs() > pt.y.abs() {
                                            return;
                                        }
                                        if f32::from(think_scroll.max_offset().y) > 0.5
                                            && think_scroll.bounds().contains(&ev.position)
                                        {
                                            return;
                                        }
                                        cx.stop_propagation();
                                        let impulse_down_px = -pt.y * 20.0;
                                        let _ = weak.update(cx, |this, cx| {
                                            this.push_wheel_impulse(impulse_down_px, cx);
                                        });
                                    },
                                );
                            },
                        )
                        .absolute()
                        .inset_0()
                        .size_full()
                    })
                    .when(!answered_receipts.is_empty(), |col| {
                        col.child(
                            div()
                                .id("transcript-question-receipts")
                                .w_full()
                                .flex_shrink_0()
                                .max_h(px(160.0))
                                .overflow_y_scroll()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .px(px(SPACE_6))
                                .py(px(SPACE_2))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(SPACE_1))
                                .children(answered_receipts.into_iter().map(|receipt| {
                                    div()
                                        .w_full()
                                        .max_w(px(760.0))
                                        .child(render_answered_receipt(&receipt, t))
                                })),
                        )
                    }),
            )
            .when_some(search_bar, |el, bar| el.child(bar))
            .when(show_copied_selection, |el| {
                let bottom_px = if show_jump_pill { 42.0 } else { SPACE_2 };
                el.child(
                    div()
                        .absolute()
                        .bottom(px(bottom_px))
                        .right(px(SPACE_4))
                        .flex()
                        .justify_end()
                        .child(
                            div()
                                .id("transcript-copied-selection-pill")
                                .h(px(26.0))
                                .px(px(SPACE_3))
                                .rounded(px(RADIUS_PILL))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.ok.alpha(0.55))
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .text_size(px(TYPE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.ok)
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .child(icon(StudioIcon::Check, ICON_SM, t.ok))
                                .child("Copied selection"),
                        ),
                )
            })
            .when(show_jump_pill, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(SPACE_2))
                        .right(px(SPACE_4))
                        .flex()
                        .justify_end()
                        .child(
                            div()
                                .id("transcript-jump-to-latest")
                                .h(px(26.0))
                                .px(px(SPACE_3))
                                .rounded(px(RADIUS_PILL))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.grid_major)
                                .hover(|s| s.bg(t.surface_hover).border_color(t.pyrite))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .text_size(px(TYPE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.ink_bright)
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.jump_to_latest(cx);
                                }))
                                .child(icon(StudioIcon::ChevronDown, ICON_SM, t.pyrite))
                                .child("Jump to latest"),
                        ),
                )
            })
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _cx| {
                        let vp_h = f32::from(list_for_scrollbar.viewport_bounds().size.height);
                        let raw_max = f32::from(list_for_scrollbar.max_offset_for_scrollbar().y);
                        let cur_off =
                            f32::from(-list_for_scrollbar.scroll_px_offset_for_scrollbar().y);
                        let live = live_follow_for_scrollbar.get();
                        let (prev_vp_h, prev_max) = last_sb_state.get();
                        let (geom, next_max) = compute_scrollbar_thumb(
                            vp_h, raw_max, cur_off, live, prev_vp_h, prev_max,
                        );
                        last_sb_state.set((vp_h, next_max));
                        last_sb_geom.set(geom);
                        if !geom.show {
                            return;
                        }
                        let track_bounds = gpui::Bounds::new(
                            gpui::point(bounds.origin.x, bounds.origin.y),
                            gpui::size(px(6.0), bounds.size.height),
                        );
                        window.paint_quad(gpui::fill(track_bounds, t.ground));
                        let border_bounds = gpui::Bounds::new(
                            gpui::point(bounds.origin.x, bounds.origin.y),
                            gpui::size(px(1.0), bounds.size.height),
                        );
                        window.paint_quad(gpui::fill(border_bounds, t.grid_minor));
                        let thumb_bounds = gpui::Bounds::new(
                            gpui::point(bounds.origin.x + px(1.0), bounds.origin.y + px(geom.top)),
                            gpui::size(px(4.0), px(geom.height)),
                        );
                        window.paint_quad(
                            gpui::fill(thumb_bounds, t.grid_intersect)
                                .corner_radii(gpui::Corners::all(px(RADIUS_PILL))),
                        );
                    },
                )
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .w(px(6.0)),
            )
            .when_some(menu_el, |el, menu| el.child(menu))
            .into_any_element()
    }
}
