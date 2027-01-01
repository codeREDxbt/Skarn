use super::*;

impl TranscriptView {
    /// Render expanded live reasoning as a single height-bounded (`max_h(320px)`)
    /// matte card with a sticky non-scrolling header and an internal scrollable prose well.
    /// Keeps the outer transcript `ListState` at one stable item so streaming never
    /// explodes into hundreds of numbered rows or teleports `FollowMode::Tail`.
    pub(super) fn render_expanded_live_thinking_card(
        &self,
        work: &TurnWorkSummaryData,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let turn_id = work.turn_id.clone();
        let toggle_id = turn_id.clone();
        let collapse_id = turn_id.clone();
        let selector_id = turn_id.clone();
        let label = work.collapsed_label();

        let visible_thought = if work.is_streaming
            && !self.motion_reduce
            && self.active_thinking_turn_id.as_deref() == Some(turn_id.as_str())
        {
            self.thinking_pacer.revealed_slice(&work.thought)
        } else {
            work.thought.as_str()
        };
        let paragraphs: Vec<String> = visible_thought
            .split("\n\n")
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect();
        let body_paragraphs = if paragraphs.is_empty() {
            vec![visible_thought.trim().to_string()]
        } else {
            paragraphs
        };

        div()
            .id(SharedString::from(format!(
                "live-thinking-expanded-card-{turn_id}"
            )))
            .debug_selector(|| "live-thinking-expanded-card".to_string())
            .w_full()
            .max_h(px(320.0))
            .rounded(px(RADIUS_SM))
            .border_1()
            .border_color(t.grid_major)
            .bg(t.surface)
            .overflow_hidden()
            .flex()
            .flex_col()
            // Sticky non-scrolling header pinned to top of the bounded card.
            .child(
                div()
                    .id(SharedString::from(format!("turn-work-trigger-{turn_id}")))
                    .debug_selector(move || format!("turn-work-trigger-{selector_id}"))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(30.0))
                    .px(px(SPACE_3))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .bg(t.surface)
                    .hover(|s| s.bg(t.faint))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_turn_expanded(toggle_id.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(StudioIcon::ChevronDown, ICON_SM, t.ink_muted))
                            .child(MonolithIndicator::render(
                                format!("work-monolith-{turn_id}"),
                                t,
                                16.0,
                                MonolithState::Working,
                                self.motion_reduce,
                            ))
                            .child(self.render_active_status_label(&label, t)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "live-thinking-collapse-btn-{turn_id}"
                            )))
                            .debug_selector(|| "live-thinking-collapse-btn".to_string())
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .px(px(SPACE_2))
                            .py(px(SPACE_HALF))
                            .rounded(px(RADIUS_1))
                            .hover(|s| s.bg(t.surface_hover))
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.live_thinking_modes
                                    .insert(collapse_id.clone(), LiveThinkingMode::Collapsed);
                                let (_, items) = this.rebuild_cached_items(cx);
                                let new_count = items.len();
                                let prev_offset = this.list_state.logical_scroll_top();
                                this.cached_items = Rc::new(items);
                                this.last_scrollbar_state.set((0.0, 0.0));
                                this.last_item_count = new_count;
                                this.list_state.reset(new_count);
                                if this.live_follow {
                                    this.list_state.set_follow_mode(FollowMode::Tail);
                                } else {
                                    this.list_state.scroll_to(prev_offset);
                                }
                                cx.notify();
                            }))
                            .child("Collapse"),
                    ),
            )
            // Internal vertically scrollable body with bottom-follow semantics.
            .child(
                div()
                    .id(SharedString::from(format!(
                        "live-thinking-expanded-scroll-{turn_id}"
                    )))
                    .debug_selector(|| "live-thinking-expanded-scroll".to_string())
                    .flex_1()
                    .min_h_0()
                    .max_h(px(288.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.expanded_thinking_scroll)
                    .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                        let dy = f32::from(ev.delta.pixel_delta(px(20.0)).y);
                        let max_y =
                            f32::from(this.expanded_thinking_scroll.max_offset().y).max(0.0);
                        let cur_y = f32::from(-this.expanded_thinking_scroll.offset().y).max(0.0);
                        let dist = (max_y - cur_y).max(0.0);
                        // Stop propagation while scrolling inside the bounded reasoning well
                        // so reading long reasoning chains never drags the outer transcript.
                        if max_y > 0.5 {
                            cx.stop_propagation();
                        }
                        if dy > 0.5 {
                            this.expanded_thinking_follow_tail = false;
                        } else if dy < -0.5 && dist <= 24.0 {
                            this.expanded_thinking_follow_tail = true;
                        }
                    }))
                    .bg(t.faint)
                    .px(px(SPACE_3))
                    .py(px(SPACE_3))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .children(body_paragraphs.into_iter().enumerate().map(|(pi, para)| {
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(TYPE_UI))
                            .line_height(lh_ui(TYPE_UI))
                            .text_color(t.ink_muted)
                            .child(SelectableText::plain(
                                SharedString::from(format!("live-think-para-{turn_id}-{pi}")),
                                para,
                                FONT_UI,
                                FontWeight::NORMAL,
                                t.ink_muted,
                                selection,
                            ))
                    })),
            )
            .into_any_element()
    }

    /// Render reasoning steps as flat, borderless canvas rows with ZERO nested `overflow_y_scroll()`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_reasoning_steps(
        &mut self,
        turn_id: &str,
        batch_ix: usize,
        steps: &[String],
        _is_streaming: bool,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!(
                "thinking-steps-{turn_id}-{batch_ix}"
            )))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(SPACE_2))
            .py(px(SPACE_HALF))
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .children(steps.iter().enumerate().map(|(si, step)| {
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_start()
                    .gap(px(SPACE_2))
                    .text_size(px(TYPE_UI))
                    .line_height(lh_ui(TYPE_UI))
                    .text_color(t.ink_muted)
                    .child(div().flex_shrink_0().text_color(t.ink_disabled).child("·"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(SelectableText::plain(
                                SharedString::from(format!("think-step-{turn_id}-{batch_ix}-{si}")),
                                step.clone(),
                                FONT_UI,
                                FontWeight::NORMAL,
                                t.ink_muted,
                                selection,
                            )),
                    )
            }))
            .into_any_element()
    }

    pub(super) fn render_interim_narration(&self, text: &str, t: StudioTheme) -> AnyElement {
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .relative()
            .pl(px(SPACE_3))
            .pr(px(SPACE_2))
            .py(px(SPACE_1))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(2.0))
                    .bottom(px(2.0))
                    .w(px(2.0))
                    .bg(t.grid_major),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(px(TYPE_UI))
                    .line_height(lh_ui(TYPE_UI))
                    .text_color(t.ink_muted)
                    .child(text.to_string()),
            )
            .into_any_element()
    }
}
