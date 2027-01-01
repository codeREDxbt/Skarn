use super::*;

impl TranscriptView {
    pub fn is_search_open(&self) -> bool {
        self.search_open
    }

    pub fn search_status(&self) -> (usize, usize) {
        if self.search_matches.is_empty() {
            (0, 0)
        } else {
            (self.search_active + 1, self.search_matches.len())
        }
    }

    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        self.recompute_search_matches(cx);
        self.search_input
            .update(cx, |inp, cx| inp.select_all_and_focus(window, cx));
        cx.notify();
    }

    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_open {
            return;
        }
        self.search_open = false;
        self.search_matches.clear();
        self.search_active = 0;
        if let Some(cb) = &self.on_search_dismiss {
            cb(window, cx);
        }
        cx.notify();
    }

    pub fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_query = query.clone();
        self.search_active = 0;
        self.search_input.update(cx, |inp, cx| {
            if inp.value() != query {
                inp.set_value(query, cx);
            }
        });
        self.recompute_search_matches(cx);
        if let Some(&item_ix) = self.search_matches.first() {
            self.list_state.scroll_to_reveal_item(item_ix);
        }
        cx.notify();
    }

    pub(super) fn recompute_search_matches(&mut self, cx: &gpui::App) {
        let _ = cx;
        self.search_matches = find_transcript_matches(&self.cached_items, &self.search_query);
        if self.search_active >= self.search_matches.len() {
            self.search_active = 0;
        }
    }

    pub fn next_search_match(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_active = (self.search_active + 1) % self.search_matches.len();
        let target = self.search_matches[self.search_active];
        self.list_state.scroll_to_reveal_item(target);
        cx.notify();
    }

    pub fn prev_search_match(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_active = if self.search_active == 0 {
            self.search_matches.len() - 1
        } else {
            self.search_active - 1
        };
        let target = self.search_matches[self.search_active];
        self.list_state.scroll_to_reveal_item(target);
        cx.notify();
    }

    fn on_search_prev(&mut self, _: &SearchPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.prev_search_match(cx);
    }

    fn on_search_next(&mut self, _: &SearchNext, _: &mut Window, cx: &mut Context<Self>) {
        self.next_search_match(cx);
    }

    fn on_search_close(&mut self, _: &SearchClose, window: &mut Window, cx: &mut Context<Self>) {
        self.close_search(window, cx);
    }

    pub(super) fn render_search_bar(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let (active, total) = self.search_status();
        let counter = format!("{active} / {total}");

        div()
            .absolute()
            .top(px(10.0))
            .left(px(12.0))
            .right(px(12.0))
            .flex()
            .justify_end()
            .child(
                div()
                    .id("transcript-search-bar")
                    .debug_selector(|| "transcript-search-bar".to_string())
                    .key_context("TranscriptSearch")
                    .track_focus(&self.search_focus_handle)
                    .on_action(cx.listener(Self::on_search_prev))
                    .on_action(cx.listener(Self::on_search_next))
                    .on_action(cx.listener(Self::on_search_close))
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .w(px(320.0))
                    .max_w_full()
                    .min_w_0()
                    .h(px(34.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_MD))
                    .bg(t.surface_floating)
                    .border_1()
                    .border_color(t.grid_major)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(StudioIcon::Search, ICON_SM, t.ink_muted))
                    .child(div().flex_1().min_w_0().child(self.search_input.clone()))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(if total > 0 {
                                t.ink_secondary
                            } else {
                                t.ink_muted
                            })
                            .flex_shrink_0()
                            .child(counter),
                    )
                    .child(
                        StudioButton::icon_only(
                            "transcript-search-prev",
                            t,
                            StudioIcon::ChevronUp,
                            22.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Previous match (Shift+Enter)"))
                        .on_click(cx.listener(|this, _, _, cx| this.prev_search_match(cx))),
                    )
                    .child(
                        StudioButton::icon_only(
                            "transcript-search-next",
                            t,
                            StudioIcon::ChevronDown,
                            22.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Next match (Enter)"))
                        .on_click(cx.listener(|this, _, _, cx| this.next_search_match(cx))),
                    )
                    .child(
                        StudioButton::icon_only(
                            "transcript-search-close",
                            t,
                            StudioIcon::Close,
                            22.0,
                            t.ink_muted,
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Close search (Esc)"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
                    ),
            )
            .into_any_element()
    }
}
