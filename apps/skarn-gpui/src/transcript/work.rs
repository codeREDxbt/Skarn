use super::tools::{classify_completed_tool, ToolActivityCategory};
use super::*;

pub(super) fn should_show_tool_outside_collapsed_drawer(
    tool: &ToolWorkItem,
    _work: &TurnWorkSummaryData,
) -> bool {
    !tool.finished && !tool.is_err && !tool.policy_blocked
}

impl TranscriptView {
    pub(super) fn toggle_turn_expanded(&mut self, turn_id: String, cx: &mut Context<Self>) {
        let is_live_thinking = self.cached_items.iter().any(|it| {
            matches!(
                it,
                TranscriptItem::AssistantWork {
                    turn_id: tid,
                    work,
                    ..
                } if tid == &turn_id
                    && work.is_streaming
                    && !work.has_visible_prose
                    && !work.thought.trim().is_empty()
            )
        });
        if is_live_thinking {
            let current = self
                .live_thinking_modes
                .get(&turn_id)
                .copied()
                .unwrap_or_default();
            let next = current.next();
            if next == LiveThinkingMode::Expanded {
                self.expanded_thinking_follow_tail = true;
            }
            self.live_thinking_modes.insert(turn_id, next);
        } else if !self.expanded_turns.remove(&turn_id) {
            self.expanded_turns.insert(turn_id);
        }
        let (_, items) = self.rebuild_cached_items(cx);
        let new_count = items.len();
        let prev_offset = self.list_state.logical_scroll_top();
        self.cached_items = Rc::new(items);
        self.last_scrollbar_state.set((0.0, 0.0));
        self.last_item_count = new_count;
        if self.live_follow {
            self.list_state.reset(new_count);
            self.list_state.set_follow_mode(FollowMode::Tail);
        } else {
            self.list_state.reset(new_count);
            self.list_state.scroll_to(prev_offset);
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn render_chronological_work_steps(
        &mut self,
        turn_id: &str,
        steps: &[WorkStep],
        include_reasoning: bool,
        include_interim: bool,
        include_tools: bool,
        is_streaming: bool,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mut reasoning_batch: Vec<String> = Vec::new();
        let mut tool_batch: Vec<&ToolWorkItem> = Vec::new();
        let mut tool_batch_is_edit = false;
        let mut batch_ix = 0usize;
        let mut group_ix = 0usize;

        let flush_reasoning = |this: &mut Self,
                               batch: &mut Vec<String>,
                               b_ix: &mut usize,
                               out: &mut Vec<AnyElement>,
                               cx: &mut Context<Self>| {
            if !batch.is_empty() {
                if include_reasoning {
                    out.push(this.render_reasoning_steps(
                        turn_id,
                        *b_ix,
                        batch,
                        is_streaming,
                        selection,
                        t,
                        cx,
                    ));
                    *b_ix += 1;
                }
                batch.clear();
            }
        };

        let flush_tools = |this: &Self,
                           batch: &mut Vec<&ToolWorkItem>,
                           is_edit: bool,
                           g_ix: &mut usize,
                           out: &mut Vec<AnyElement>,
                           cx: &mut Context<Self>| {
            if batch.is_empty() {
                return;
            }
            if is_edit || batch.len() >= 2 {
                out.push(this.render_tool_group_row(turn_id, *g_ix, batch, is_edit, t, cx));
                *g_ix += 1;
            } else {
                out.push(this.render_tool_row(batch[0], t, cx));
            }
            batch.clear();
        };

        for step in steps {
            match step {
                WorkStep::Reasoning(s) => {
                    flush_tools(
                        self,
                        &mut tool_batch,
                        tool_batch_is_edit,
                        &mut group_ix,
                        &mut out,
                        cx,
                    );
                    reasoning_batch.push(s.clone());
                }
                WorkStep::InterimNarration(text) => {
                    flush_tools(
                        self,
                        &mut tool_batch,
                        tool_batch_is_edit,
                        &mut group_ix,
                        &mut out,
                        cx,
                    );
                    flush_reasoning(self, &mut reasoning_batch, &mut batch_ix, &mut out, cx);
                    if include_interim {
                        out.push(self.render_interim_narration(text, t));
                    }
                }
                WorkStep::Tool(tool) => {
                    flush_reasoning(self, &mut reasoning_batch, &mut batch_ix, &mut out, cx);
                    if !include_tools {
                        continue;
                    }
                    match classify_completed_tool(tool) {
                        None => {
                            // Active/running, errored/blocked, or subagent/control tools
                            // MUST ALWAYS remain ungrouped and directly visible.
                            flush_tools(
                                self,
                                &mut tool_batch,
                                tool_batch_is_edit,
                                &mut group_ix,
                                &mut out,
                                cx,
                            );
                            out.push(self.render_tool_row(tool, t, cx));
                        }
                        Some(ToolActivityCategory::Edit) => {
                            if !tool_batch.is_empty() && !tool_batch_is_edit {
                                flush_tools(
                                    self,
                                    &mut tool_batch,
                                    false,
                                    &mut group_ix,
                                    &mut out,
                                    cx,
                                );
                            }
                            tool_batch_is_edit = true;
                            tool_batch.push(tool);
                        }
                        Some(_) => {
                            if !tool_batch.is_empty() && tool_batch_is_edit {
                                flush_tools(
                                    self,
                                    &mut tool_batch,
                                    true,
                                    &mut group_ix,
                                    &mut out,
                                    cx,
                                );
                            }
                            tool_batch_is_edit = false;
                            tool_batch.push(tool);
                        }
                    }
                }
            }
        }
        flush_tools(
            self,
            &mut tool_batch,
            tool_batch_is_edit,
            &mut group_ix,
            &mut out,
            cx,
        );
        flush_reasoning(self, &mut reasoning_batch, &mut batch_ix, &mut out, cx);
        out
    }

    pub(super) fn render_work_summary(
        &mut self,
        work: &TurnWorkSummaryData,
        mode: TranscriptViewMode,
        flatten_reasoning: bool,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_expanded = self.expanded_turns.contains(&work.turn_id);
        let turn_id = work.turn_id.clone();
        let is_live_thinking =
            work.is_streaming && !work.has_visible_prose && !work.thought.trim().is_empty();

        // Live thinking before visible prose toggles strictly between 2 states:
        // Collapsed (default 1-line header) <-> Expanded (single bounded matte card
        // with sticky header + internal scrollable prose well).
        if is_live_thinking {
            let live_mode = self
                .live_thinking_modes
                .get(&turn_id)
                .copied()
                .unwrap_or_default();
            return match live_mode {
                LiveThinkingMode::Collapsed => self.render_disclosure_drawer(
                    &turn_id,
                    &work.collapsed_label(),
                    work,
                    false,
                    false,
                    true,
                    selection,
                    t,
                    cx,
                ),
                LiveThinkingMode::Expanded => {
                    self.render_expanded_live_thinking_card(work, selection, t, cx)
                }
            };
        }

        if mode == TranscriptViewMode::Verbose {
            let children = self.render_chronological_work_steps(
                &turn_id,
                &work.timeline_steps,
                !flatten_reasoning,
                true,
                true,
                work.is_streaming,
                selection,
                t,
                cx,
            );
            return div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .children(children)
                .into_any_element();
        }

        if mode == TranscriptViewMode::Thinking {
            let thought_and_interim = self.render_chronological_work_steps(
                &turn_id,
                &work.timeline_steps,
                !flatten_reasoning,
                true,
                false,
                work.is_streaming,
                selection,
                t,
                cx,
            );
            return div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .children(thought_and_interim)
                .when(!work.tools.is_empty(), |el| {
                    let label = if work.is_streaming {
                        work.collapsed_label()
                    } else {
                        format!(
                            "Worked for {:.1}s · {} {}",
                            work.duration_seconds,
                            work.calls_count(),
                            if work.calls_count() == 1 {
                                "call"
                            } else {
                                "calls"
                            }
                        )
                    };
                    el.child(self.render_disclosure_drawer(
                        &turn_id,
                        &label,
                        work,
                        is_expanded,
                        false,
                        false,
                        selection,
                        t,
                        cx,
                    ))
                })
                .into_any_element();
        }

        if mode == TranscriptViewMode::Summary {
            let in_editor = self.in_editor;
            return div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .when(!work.modified_files.is_empty(), |el| {
                    el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap(px(SPACE_2))
                            .children(work.modified_files.iter().enumerate().map(|(i, path)| {
                                let target_path = path.clone();
                                div()
                                    .id(SharedString::from(format!(
                                        "summary-file-pill-{turn_id}-{i}"
                                    )))
                                    .max_w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                                    .active(|s| s.bg(t.surface_active))
                                    .cursor_pointer()
                                    .tooltip(studio_tooltip(t, format!("View diff for {path}")))
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_primary)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.open_turn_file_diff(&target_path, in_editor, cx);
                                        });
                                    }))
                                    .child(div().min_w_0().truncate().child(path.clone()))
                            })),
                    )
                })
                .child(self.render_disclosure_drawer(
                    &turn_id,
                    &work.summary_toggle_label(),
                    work,
                    is_expanded,
                    !flatten_reasoning,
                    false,
                    selection,
                    t,
                    cx,
                ))
                .into_any_element();
        }

        self.render_disclosure_drawer(
            &turn_id,
            &work.collapsed_label(),
            work,
            is_expanded,
            !flatten_reasoning,
            false,
            selection,
            t,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_disclosure_drawer(
        &mut self,
        turn_id: &str,
        label: &str,
        work: &TurnWorkSummaryData,
        is_expanded: bool,
        include_reasoning: bool,
        hide_body: bool,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggle_id = turn_id.to_string();
        let selector_id = turn_id.to_string();

        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("turn-work-trigger-{turn_id}")))
                    .debug_selector(move || format!("turn-work-trigger-{selector_id}"))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(28.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .hover(|s| s.bg(t.surface.alpha(0.45)))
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
                            .child(icon(
                                if is_expanded {
                                    StudioIcon::ChevronDown
                                } else {
                                    StudioIcon::ChevronRight
                                },
                                ICON_SM,
                                t.ink_muted,
                            ))
                            .when(work.is_streaming, |el| {
                                el.child(MonolithIndicator::render(
                                    format!("work-monolith-{turn_id}"),
                                    t,
                                    14.0,
                                    MonolithState::Working,
                                    self.motion_reduce,
                                ))
                            })
                            .when(!work.is_streaming, |el| {
                                let (ic, color) = if work.unresolved_issues > 0 {
                                    (StudioIcon::Warning, t.warn)
                                } else {
                                    (StudioIcon::Check, t.ink_muted)
                                };
                                el.child(icon(ic, ICON_SM, color))
                            })
                            .child(if work.is_streaming {
                                self.render_active_status_label(label, t)
                            } else {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .truncate()
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_UI))
                                    .text_color(t.prose_muted)
                                    .child(label.to_string())
                                    .into_any_element()
                            }),
                    )
                    .when(!work.is_streaming && work.unresolved_issues > 0, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .px(px(SPACE_2))
                                .py(px(SPACE_HALF))
                                .rounded(px(RADIUS_2))
                                .bg(t.err_well)
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.err)
                                .child(format!(
                                    "{} {}",
                                    work.unresolved_issues,
                                    if work.unresolved_issues == 1 {
                                        "issue"
                                    } else {
                                        "issues"
                                    }
                                )),
                        )
                    }),
            )
            .when(!is_expanded && !hide_body, |el| {
                // Keep only actively running (non-failed, non-blocked) tool calls visible
                // outside collapsed drawers. Failed, denied, and canceled tool rows stay
                // strictly inside the expandable `>` drawer both while streaming and after completion.
                let visible_tools: Vec<AnyElement> = work
                    .tools
                    .iter()
                    .filter(|tool| should_show_tool_outside_collapsed_drawer(tool, work))
                    .map(|tool| self.render_tool_row(tool, t, cx))
                    .collect();
                if visible_tools.is_empty() {
                    el
                } else {
                    el.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .ml(px(SPACE_3))
                            .pl(px(SPACE_3))
                            .pt(px(SPACE_HALF))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .children(visible_tools),
                    )
                }
            })
            .when(is_expanded && !hide_body, |el| {
                let body_items = self.render_chronological_work_steps(
                    turn_id,
                    &work.timeline_steps,
                    include_reasoning,
                    include_reasoning,
                    true,
                    work.is_streaming,
                    selection,
                    t,
                    cx,
                );
                if body_items.is_empty() {
                    el
                } else {
                    el.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .ml(px(SPACE_3))
                            .pl(px(SPACE_3))
                            .py(px(SPACE_1))
                            .border_l_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .children(body_items),
                    )
                }
            })
            .into_any_element()
    }
}
