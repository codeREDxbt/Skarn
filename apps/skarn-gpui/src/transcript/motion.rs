use super::*;

const STATUS_SWEEP_PERIOD_SECS: f32 = 1.8;

/// Gentle sine luminance pulse between `ink_muted` and `ink_primary` (~1.8s period).
pub(super) fn status_sweep_color(t: StudioTheme, phase_secs: f32) -> gpui::Rgba {
    let wave = 0.5 - 0.5 * (phase_secs * (std::f32::consts::TAU / STATUS_SWEEP_PERIOD_SECS)).cos();
    gpui::Rgba {
        r: t.ink_muted.r + (t.ink_primary.r - t.ink_muted.r) * wave,
        g: t.ink_muted.g + (t.ink_primary.g - t.ink_muted.g) * wave,
        b: t.ink_muted.b + (t.ink_primary.b - t.ink_muted.b) * wave,
        a: t.ink_muted.a + (t.ink_primary.a - t.ink_muted.a) * wave,
    }
}

/// Split `Working · Xs · <verb>` so only the single active working verb sweeps.
pub(super) fn split_active_status_label(label: &str) -> (&str, &str) {
    let sep = " · ";
    if label.starts_with("Working · ") {
        let mut matches = label.match_indices(sep);
        if let (Some(_), Some((pos, _))) = (matches.next(), matches.next()) {
            let split = pos + sep.len();
            return (&label[..split], &label[split..]);
        }
    }
    if let Some(pos) = label.rfind(sep) {
        let split = pos + sep.len();
        (&label[..split], &label[split..])
    } else {
        ("", label)
    }
}

impl TranscriptView {
    pub(super) fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.live_follow = true;
        self.last_scroll_was_down.set(true);
        self.list_state.set_follow_mode(FollowMode::Tail);
        self.list_state.scroll_to_end();
        cx.notify();
    }

    pub(super) fn distance_from_bottom(&self) -> f32 {
        let max_y = f32::from(self.list_state.max_offset_for_scrollbar().y).max(0.0);
        let cur_y = f32::from(-self.list_state.scroll_px_offset_for_scrollbar().y).max(0.0);
        (max_y - cur_y).max(0.0)
    }

    #[cfg(test)]
    pub(crate) fn scroll_state_snapshot(&self) -> (f32, f32, bool, bool) {
        let offset_y = f32::from(self.list_state.scroll_px_offset_for_scrollbar().y);
        let dist = self.distance_from_bottom();
        (
            offset_y,
            dist,
            self.live_follow,
            self.list_state.is_following_tail(),
        )
    }

    #[cfg(test)]
    pub(crate) fn painted_scrollbar_snapshot(&self) -> ScrollbarThumbGeometry {
        self.last_painted_scrollbar.get()
    }

    #[cfg(test)]
    pub(crate) fn list_state_for_test(&self) -> ListState {
        self.list_state.clone()
    }

    pub(super) fn splice_preserving_scroll(&mut self, range: std::ops::Range<usize>, count: usize) {
        #[cfg(test)]
        {
            self.splice_count += 1;
            self.spliced_ranges.push((range.clone(), count));
        }
        if self.live_follow {
            // `ListAlignment::Bottom` + `FollowMode::Tail` anchors the bottom edge during layout
            // itself — zero post-layout `scroll_to_reveal_item` bounce on line wraps.
            self.list_state.splice(range, count);
        } else {
            let prev_offset = self.list_state.logical_scroll_top();
            let range_start = range.start;
            self.list_state.splice(range, count);
            if range_start <= prev_offset.item_ix {
                self.list_state.scroll_to(prev_offset);
            }
        }
    }

    pub(super) fn push_wheel_impulse(&mut self, delta_down_px: f32, cx: &mut Context<Self>) {
        if !delta_down_px.is_finite() || delta_down_px.abs() < 0.1 {
            return;
        }
        if delta_down_px < 0.0 {
            self.last_scroll_was_down.set(false);
            self.wheel_pending_tail_reengage = false;
            if self.live_follow {
                self.live_follow = false;
                self.list_state.set_follow_mode(FollowMode::Normal);
            }
        } else {
            self.last_scroll_was_down.set(true);
            self.wheel_pending_tail_reengage = true;
        }

        // Accumulate a residual delta instead of pre-clamping against a potentially
        // stale `[0, max_y]` bound (virtualized `ListState` bounds can lag behind
        // `FollowMode::Tail` or unmeasured items above the viewport).
        if self.wheel_scroll_spring.is_settled() {
            self.wheel_scroll_spring.snap_to(0.0);
            self.last_wheel_applied = 0.0;
        }
        let remaining = self.wheel_scroll_spring.target - self.last_wheel_applied;
        self.wheel_scroll_spring.target = self.last_wheel_applied + remaining + delta_down_px;
        let _ = self.motion_clock.tick(cx.background_executor());
        // Do NOT call `window.request_animation_frame()` inside a mouse event listener:
        // GPUI 0.3.0 requires `current_view()` during render/layout/prepaint/paint.
        // `cx.notify()` triggers `render()` -> `advance_motion()`, which schedules the frame.
        cx.notify();
    }

    pub(super) fn advance_motion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reduce_motion = cx.reduce_motion();
        self.motion_reduce = reduce_motion;
        let dt_secs = self.motion_clock.tick(cx.background_executor());

        // 1. Sync & advance active streaming tail block pacer.
        //    When a streaming block completes while unrevealed text remains, run a short
        //    capped finish-drain glide (<= 350ms) instead of snapping the full page in 1 frame.
        let last_block_info = self.cached_items.last().and_then(|item| match item {
            TranscriptItem::AssistantBlock {
                id,
                raw_markdown,
                is_streaming_tail,
                turn_finished,
                ..
            } => Some((
                id.clone(),
                raw_markdown.clone(),
                *is_streaming_tail && !*turn_finished,
            )),
            _ => None,
        });
        let tail_active = if let Some((id, raw, is_live_stream)) = last_block_info {
            if is_live_stream {
                if self.active_tail_block_id.as_deref() != Some(id.as_str()) {
                    self.tail_pacer
                        .reset_for_new_block(&raw, true, reduce_motion);
                    self.active_tail_block_id = Some(id);
                } else {
                    self.tail_pacer.sync_target(&raw, true, reduce_motion);
                }
                if reduce_motion {
                    false
                } else if dt_secs > 0.0 {
                    self.tail_pacer.step_dt(&raw, dt_secs)
                } else {
                    !self.tail_pacer.is_settled()
                }
            } else if !reduce_motion
                && self.active_tail_block_id.as_deref() == Some(id.as_str())
                && !self.tail_pacer.is_settled()
            {
                if !self.tail_pacer.is_finish_draining() {
                    self.tail_pacer
                        .start_finish_drain(&raw, FINISH_DRAIN_MAX_SECS);
                }
                let active = if dt_secs > 0.0 {
                    self.tail_pacer.step_dt(&raw, dt_secs)
                } else {
                    !self.tail_pacer.is_settled()
                };
                if !active {
                    self.active_tail_block_id = None;
                    self.tail_pacer.flush(raw.len());
                    self.block_entrance_ages.clear();
                }
                active
            } else {
                self.active_tail_block_id = None;
                self.tail_pacer.flush(0);
                self.block_entrance_ages.clear();
                false
            }
        } else {
            self.active_tail_block_id = None;
            self.tail_pacer.flush(0);
            self.block_entrance_ages.clear();
            false
        };

        // 2. Sync & advance bounded expanded live thinking card pacer.
        let think_info = self.cached_items.iter().rev().find_map(|item| match item {
            TranscriptItem::AssistantWork { turn_id, work, .. }
                if work.is_streaming
                    && !work.has_visible_prose
                    && !work.thought.trim().is_empty()
                    && self
                        .live_thinking_modes
                        .get(turn_id)
                        .copied()
                        .unwrap_or_default()
                        == LiveThinkingMode::Expanded =>
            {
                Some((turn_id.clone(), work.thought.clone()))
            }
            _ => None,
        });
        let think_active = if let Some((tid, thought)) = think_info {
            if self.active_thinking_turn_id.as_deref() != Some(tid.as_str()) {
                self.thinking_pacer
                    .reset_for_new_block(&thought, true, reduce_motion);
                self.active_thinking_turn_id = Some(tid);
            } else {
                self.thinking_pacer
                    .sync_target(&thought, true, reduce_motion);
            }
            if reduce_motion {
                false
            } else if dt_secs > 0.0 {
                self.thinking_pacer.step_dt(&thought, dt_secs)
            } else {
                !self.thinking_pacer.is_settled()
            }
        } else {
            self.active_thinking_turn_id = None;
            self.thinking_pacer.flush(0);
            false
        };

        // 3. Advance discrete mouse-wheel spring safely outside `scroll_handler`.
        let wheel_active = if reduce_motion {
            self.wheel_scroll_spring.snap_to(0.0);
            self.last_wheel_applied = 0.0;
            self.wheel_pending_tail_reengage = false;
            false
        } else if !self.wheel_scroll_spring.is_settled() {
            let running = if dt_secs > 0.0 {
                self.wheel_scroll_spring.step_dt(dt_secs)
            } else {
                true
            };
            let desired_delta = self.wheel_scroll_spring.value - self.last_wheel_applied;
            if desired_delta.abs() > 0.01 {
                let viewport_h = f32::from(self.list_state.viewport_bounds().size.height);
                let max_y = f32::from(self.list_state.max_offset_for_scrollbar().y).max(0.0);
                let logical_top = self.list_state.logical_scroll_top();
                let is_bottom_sentinel = logical_top.item_ix >= self.list_state.item_count();
                if viewport_h <= 0.0 || max_y <= 0.5 {
                    self.wheel_scroll_spring.snap_to(0.0);
                    self.last_wheel_applied = 0.0;
                    self.wheel_pending_tail_reengage = false;
                    false
                } else {
                    let cur_y = if is_bottom_sentinel {
                        max_y
                    } else {
                        f32::from(-self.list_state.scroll_px_offset_for_scrollbar().y)
                            .clamp(0.0, max_y)
                    };
                    let clamped_next = (cur_y + desired_delta).clamp(0.0, max_y);
                    let actual_delta = clamped_next - cur_y;
                    if actual_delta.abs() > 0.01 {
                        if is_bottom_sentinel && actual_delta < 0.0 {
                            // `ListState::scroll_by` reads `logical_scroll_top()`, which
                            // returns `(item_count, 0)` (offset = total_content_height)
                            // when `scroll_anchor` is `None` in `ListAlignment::Bottom`.
                            // Small negative steps get clamped back to `None` during layout.
                            // Anchor relative to `max_y` via `set_offset_from_scrollbar`
                            // so upward scrolling from the bottom detaches cleanly on frame 1.
                            self.list_state
                                .set_offset_from_scrollbar(gpui::point(px(0.0), px(-clamped_next)));
                        } else {
                            self.list_state.scroll_by(px(actual_delta));
                        }
                        self.last_wheel_applied += actual_delta;
                    }
                    let at_true_top =
                        logical_top.item_ix == 0 && f32::from(logical_top.offset_in_item) <= 0.01;
                    if (clamped_next <= 0.01 && desired_delta < 0.0 && at_true_top)
                        || (max_y - clamped_next <= 0.5 && desired_delta > 0.0)
                    {
                        self.wheel_scroll_spring.snap_to(0.0);
                        self.last_wheel_applied = 0.0;
                        if desired_delta > 0.0
                            && self.wheel_pending_tail_reengage
                            && !self.live_follow
                        {
                            self.wheel_pending_tail_reengage = false;
                            self.live_follow = true;
                            self.list_state.set_follow_mode(FollowMode::Tail);
                        }
                        false
                    } else if !running {
                        self.wheel_scroll_spring.snap_to(0.0);
                        self.last_wheel_applied = 0.0;
                        if self.wheel_pending_tail_reengage
                            && !self.live_follow
                            && self.distance_from_bottom() <= 24.0
                        {
                            self.wheel_pending_tail_reengage = false;
                            self.live_follow = true;
                            self.list_state.set_follow_mode(FollowMode::Tail);
                        }
                        false
                    } else {
                        true
                    }
                }
            } else if !running {
                self.wheel_scroll_spring.snap_to(0.0);
                self.last_wheel_applied = 0.0;
                if self.wheel_pending_tail_reengage
                    && !self.live_follow
                    && self.distance_from_bottom() <= 24.0
                {
                    self.wheel_pending_tail_reengage = false;
                    self.live_follow = true;
                    self.list_state.set_follow_mode(FollowMode::Tail);
                }
                false
            } else {
                true
            }
        } else {
            self.wheel_scroll_spring.snap_to(0.0);
            self.last_wheel_applied = 0.0;
            false
        };

        // 4. Advance grouped transcript tool row chevron/opacity springs.
        let mut group_active_count = 0usize;
        for (gid, spring) in self.tool_group_springs.iter_mut() {
            let tgt = if self.expanded_tool_groups.contains(gid) {
                1.0
            } else {
                0.0
            };
            spring.set_target(tgt, reduce_motion);
            if dt_secs > 0.0 {
                if spring.step_dt(dt_secs) {
                    group_active_count += 1;
                }
            } else if !spring.is_settled() {
                group_active_count += 1;
            }
        }

        // 5. Advance one-shot 160ms new-block entrance animations (never re-triggers).
        const BLOCK_ENTRANCE_DURATION_SECS: f32 = 0.160;
        if reduce_motion {
            self.block_entrance_ages.clear();
        } else if dt_secs > 0.0 && !self.block_entrance_ages.is_empty() {
            let clamped_dt = dt_secs.clamp(
                crate::ui::motion::MIN_DT_SECS,
                crate::ui::motion::MAX_DT_SECS,
            );
            self.block_entrance_ages.retain(|_, age| {
                *age += clamped_dt;
                *age < BLOCK_ENTRANCE_DURATION_SECS
            });
        }

        // 6. Advance quiet active-status luminance sweep strictly while a turn is working
        //    and `!reduce_motion`. Drops immediately to 0 idle once work finishes.
        let has_active_work = self.cached_items.iter().rev().any(|it| match it {
            TranscriptItem::AssistantWork { work, .. } => work.is_streaming,
            TranscriptItem::AssistantFooter {
                is_streaming: true,
                full_prose,
                has_work: false,
                ..
            } => full_prose.is_empty(),
            TranscriptItem::AssistantTurn {
                is_streaming: true,
                work,
                prose,
                ..
            } => work.as_deref().is_some_and(|w| w.is_streaming) || prose.is_empty(),
            _ => false,
        });
        let status_sweep_active = has_active_work && !reduce_motion;
        if status_sweep_active {
            if dt_secs > 0.0 {
                let clamped_dt = dt_secs.clamp(
                    crate::ui::motion::MIN_DT_SECS,
                    crate::ui::motion::MAX_DT_SECS,
                );
                self.status_sweep_phase =
                    (self.status_sweep_phase + clamped_dt).rem_euclid(STATUS_SWEEP_PERIOD_SECS);
            }
        } else {
            self.status_sweep_phase = 0.0;
        }
        self.status_sweep_active = status_sweep_active;

        // 7. Advance per-agent cold-start launch emblem strictly while `launch_state.is_some()`
        //    and `!reduce_motion`. Drops strictly to 0 idle once launch clears or reduce_motion is on.
        let is_launching = self.bridge.read(cx).active_session_launch_state().is_some();
        let launch_anim_active = is_launching && !reduce_motion;
        if launch_anim_active {
            if dt_secs > 0.0 {
                let clamped_dt = dt_secs.clamp(
                    crate::ui::motion::MIN_DT_SECS,
                    crate::ui::motion::MAX_DT_SECS,
                );
                self.launch_phase_secs = (self.launch_phase_secs + clamped_dt)
                    .rem_euclid(crate::ui::launch_emblem::LAUNCH_EMBLEM_PERIOD_SECS);
            }
        } else {
            self.launch_phase_secs = 0.0;
        }
        self.launch_anim_active = launch_anim_active;

        // Keep expanded live reasoning well scrolled to tail outside render pass.
        if self.expanded_thinking_follow_tail && self.active_thinking_turn_id.is_some() {
            let max_y = f32::from(self.expanded_thinking_scroll.max_offset().y).max(0.0);
            if max_y > 0.0 {
                self.expanded_thinking_scroll
                    .set_offset(gpui::point(px(0.0), px(-max_y)));
            }
        }

        let active_count = usize::from(tail_active)
            + usize::from(think_active)
            + usize::from(wheel_active)
            + group_active_count
            + self.block_entrance_ages.len()
            + usize::from(status_sweep_active)
            + usize::from(launch_anim_active);
        self.bridge
            .read(cx)
            .frame_telemetry
            .set_transcript_active(active_count);
        if active_count > 0 {
            window.request_animation_frame();
        } else {
            self.motion_clock.reset();
        }
    }

    pub(super) fn active_status_color(&self, t: StudioTheme) -> gpui::Rgba {
        if self.status_sweep_active && !self.motion_reduce {
            status_sweep_color(t, self.status_sweep_phase)
        } else {
            t.ink_muted
        }
    }

    pub(super) fn render_active_status_label(&self, label: &str, t: StudioTheme) -> AnyElement {
        let (prefix, verb) = split_active_status_label(label);
        let active_color = self.active_status_color(t);
        div()
            .debug_selector(|| "transcript-active-status-label".to_string())
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .font_features(tabular_nums())
            .text_size(px(TYPE_UI))
            .when(!prefix.is_empty(), |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(t.ink_muted)
                        .child(prefix.to_string()),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .truncate()
                    .text_color(active_color)
                    .child(single_line_tool_hint(verb)),
            )
            .into_any_element()
    }

    #[cfg(test)]
    pub(crate) fn active_animation_count(&self) -> usize {
        usize::from(!self.tail_pacer.is_settled())
            + usize::from(!self.thinking_pacer.is_settled())
            + usize::from(!self.wheel_scroll_spring.is_settled())
            + self
                .tool_group_springs
                .values()
                .filter(|s| !s.is_settled())
                .count()
            + self.block_entrance_ages.len()
            + usize::from(self.status_sweep_active)
            + usize::from(self.launch_anim_active)
    }

    #[cfg(test)]
    pub(crate) fn launch_anim_snapshot(&self) -> (bool, f32) {
        (self.launch_anim_active, self.launch_phase_secs)
    }

    #[cfg(test)]
    pub(crate) fn status_sweep_snapshot(&self) -> (bool, f32) {
        (self.status_sweep_active, self.status_sweep_phase)
    }

    #[cfg(test)]
    pub(crate) fn tail_pacer_snapshot(&self) -> (usize, usize, bool, usize) {
        (
            self.tail_pacer.revealed_byte_len(),
            self.tail_pacer.target_byte_len(),
            self.tail_pacer.is_settled(),
            self.tail_pacer.active_rendered_fade_alphas().len(),
        )
    }

    #[cfg(test)]
    pub(crate) fn wheel_spring_snapshot(&self) -> (f32, f32, bool) {
        (
            self.wheel_scroll_spring.value,
            self.wheel_scroll_spring.target,
            self.wheel_scroll_spring.is_settled(),
        )
    }
}
