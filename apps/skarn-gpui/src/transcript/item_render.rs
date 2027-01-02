use super::*;

impl TranscriptView {
    pub(super) fn render_item(
        &mut self,
        idx: usize,
        item: &TranscriptItem,
        mode: TranscriptViewMode,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_search_match = self.search_open && self.search_matches.contains(&idx);
        let is_active_search_match =
            self.search_open && self.search_matches.get(self.search_active).copied() == Some(idx);
        let inner: AnyElement = match item {
            TranscriptItem::UserMessage { id, text, images } => {
                self.render_user_message(idx, id, text, images, t, cx)
            }
            TranscriptItem::AssistantWork { work, .. } => {
                let sel_ctx = self.make_selection_context(idx, t);
                self.render_work_summary(work, mode, true, Some(&sel_ctx), t, cx)
            }
            TranscriptItem::AssistantReasoningStep {
                id,
                step_index,
                text,
                ..
            } => {
                let sel_ctx = self.make_selection_context(idx, t);
                let step_copy_text = text.clone();
                div()
                    .id(SharedString::from(format!("flat-reason-{id}")))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_1))
                    .bg(t.faint)
                    .border_l_2()
                    .border_color(t.pyrite.alpha(0.55))
                    .flex()
                    .items_start()
                    .gap(px(SPACE_2))
                    .text_size(px(TYPE_UI))
                    .line_height(lh_ui(TYPE_UI))
                    .text_color(t.ink_secondary)
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let c_text = this
                                .selected_text()
                                .unwrap_or_else(|| step_copy_text.clone());
                            let entries = vec![ContextMenuEntry::Action(
                                ContextMenuItem::new("reason-copy", "Copy", move |_, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        c_text.clone(),
                                    ));
                                })
                                .with_shortcut("Ctrl+C")
                                .with_icon(StudioIcon::Copy),
                            )];
                            this.show_context_menu(ev.position, entries, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .child(format!("{:02}", step_index + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(SelectableText::plain(
                                SharedString::from(format!("flat-reason-text-{id}")),
                                text.clone(),
                                FONT_UI,
                                FontWeight::NORMAL,
                                t.ink_secondary,
                                Some(&sel_ctx),
                            )),
                    )
                    .into_any_element()
            }
            TranscriptItem::AssistantBlock {
                id,
                turn_id,
                block_index,
                raw_markdown,
                is_unclosed_fence,
                is_streaming_tail,
                turn_finished,
                ..
            } => {
                let block_turn_id = turn_id.clone();
                let on_copy_code = &self.md_on_copy_code;
                let on_run_code = &self.md_on_run_code;
                let on_toggle_wrap = &self.md_on_toggle_wrap;
                let resolve_file_path = &self.md_resolve_file_path;
                let on_open_file = &self.md_on_open_file;
                let on_code_menu = &self.md_on_code_menu;

                let use_pacer = !self.motion_reduce
                    && self.active_tail_block_id.as_deref() == Some(id.as_str())
                    && ((*is_streaming_tail && !*turn_finished) || !self.tail_pacer.is_settled());
                let (cached_block, fade_spans) = if use_pacer {
                    let revealed_md = self.tail_pacer.revealed_slice(raw_markdown);
                    let revealed_unclosed = unclosed_code_fence_marker(revealed_md).is_some();
                    let block = self
                        .md_cache
                        .parse_single_block(revealed_md, revealed_unclosed, t);
                    let rendered_len = estimate_rendered_block_byte_len(&block.blocks);
                    self.tail_pacer.record_rendered_len(rendered_len);
                    let fades = self.tail_pacer.active_rendered_fade_alphas();
                    (block, fades)
                } else {
                    (
                        self.md_cache
                            .parse_single_block(raw_markdown, *is_unclosed_fence, t),
                        Vec::new(),
                    )
                };
                let sel_ctx = self.make_selection_context(idx, t);
                let tail_fade = (!fade_spans.is_empty()).then(|| TailFadeContext::new(&fade_spans));
                let opts = MarkdownRenderOptions {
                    copied_key: self.copied_key.as_deref(),
                    wrapped_keys: Some(&self.wrapped_code_blocks),
                    on_copy_code,
                    on_run_code: Some(on_run_code),
                    on_toggle_wrap: Some(on_toggle_wrap),
                    on_code_context_menu: Some(on_code_menu),
                    resolve_file_path: Some(resolve_file_path),
                    on_open_file: Some(on_open_file),
                    selection: Some(&sel_ctx),
                    tail_fade,
                };
                let clicked_block_md = raw_markdown.clone();
                let scope_id = format!("{id}-blk-{block_index}");
                let entrance_style = if !self.motion_reduce {
                    self.block_entrance_ages.get(id).map(|&age| {
                        let p = crate::ui::motion::ease_out_cubic((age / 0.160).clamp(0.0, 1.0));
                        (p, 3.0 * (1.0 - p))
                    })
                } else {
                    None
                };
                div()
                    .w_full()
                    .when_some(entrance_style, |el, (opacity, y_off)| {
                        el.relative().top(px(y_off)).opacity(opacity)
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let full_md = this.collect_turn_prose(&block_turn_id);
                            if full_md.is_empty() && clicked_block_md.is_empty() {
                                return;
                            }
                            let c_copy = this
                                .selected_text()
                                .unwrap_or_else(|| clicked_block_md.clone());
                            let c_resp = full_md.clone();
                            let c_md = full_md.clone();
                            let c_prev = full_md.clone();
                            let has_artifact = full_md.contains("```") || full_md.len() > 240;
                            let bridge_prev = this.bridge.clone();
                            let mut entries = vec![
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new("asst-copy", "Copy", move |_, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            c_copy.clone(),
                                        ));
                                    })
                                    .with_shortcut("Ctrl+C")
                                    .with_icon(StudioIcon::Copy),
                                ),
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "asst-copy-response",
                                        "Copy Response",
                                        move |_, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                c_resp.clone(),
                                            ));
                                        },
                                    )
                                    .with_icon(StudioIcon::Copy),
                                ),
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "asst-copy-md",
                                        "Copy as Markdown",
                                        move |_, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                c_md.clone(),
                                            ));
                                        },
                                    )
                                    .with_icon(StudioIcon::Code),
                                ),
                            ];
                            if has_artifact {
                                entries.push(ContextMenuEntry::Separator);
                                entries.push(ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "asst-open-preview",
                                        "Open in Preview",
                                        move |_, cx| {
                                            bridge_prev.update(cx, |b, cx| {
                                                b.open_inline_preview(
                                                    "response.md".into(),
                                                    c_prev.clone(),
                                                    Some("markdown".into()),
                                                    cx,
                                                );
                                            });
                                        },
                                    )
                                    .with_icon(StudioIcon::File),
                                ));
                            }
                            this.show_context_menu(ev.position, entries, window, cx);
                        }),
                    )
                    .child(render_single_cached_markdown_block(
                        &scope_id,
                        &cached_block,
                        t,
                        &opts,
                    ))
                    .into_any_element()
            }
            TranscriptItem::AssistantFooter {
                id,
                turn_id,
                full_prose,
                work,
                is_streaming,
                error,
                has_work,
            } => {
                let copy_md = if !full_prose.is_empty() {
                    full_prose.to_string()
                } else {
                    self.collect_turn_prose(turn_id)
                };
                let group_name = SharedString::from(format!("asst-footer-{id}"));
                let is_latest = !*is_streaming
                    && self.latest_settled_assistant_turn_id() == Some(turn_id.as_str());
                let trigger_prompt = if !*is_streaming {
                    self.trigger_user_prompt_for_item(idx)
                } else {
                    None
                };
                let retry_prompt_for_error = trigger_prompt.clone();
                let is_turn_running_for_footer = self.bridge.read(cx).is_active_turn_running();
                let extracted_plan = if !*is_streaming && !full_prose.is_empty() {
                    extract_structured_plan(id, full_prose)
                } else {
                    None
                };
                let plan_approved = extracted_plan
                    .as_ref()
                    .is_some_and(|p| self.bridge.read(cx).approved_plan_ids.contains(&p.id));
                let file_change_strip = if !*is_streaming {
                    work.as_deref()
                        .filter(|w| !w.file_changes.is_empty())
                        .map(|w| self.render_turn_checkpoint_card(turn_id, w, t, cx))
                } else {
                    None
                };
                let artifacts_strip = if !*is_streaming {
                    self.render_referenced_artifacts_strip(id, &copy_md, work.as_deref(), t, cx)
                } else {
                    None
                };
                let action_strip = if !*is_streaming {
                    self.render_assistant_action_strip(
                        super::actions::AssistantActions {
                            id,
                            turn_id,
                            full_markdown: copy_md,
                            trigger_prompt,
                            is_latest,
                            group_name: group_name.clone(),
                        },
                        t,
                        cx,
                    )
                } else {
                    None
                };
                div()
                    .group(group_name)
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .when_some(extracted_plan, |el, plan| {
                        el.child(self.render_plan_card(&plan, plan_approved, None, t, cx))
                    })
                    .when_some(file_change_strip, |el, strip| el.child(strip))
                    .when_some(artifacts_strip, |el, strip| el.child(strip))
                    .when(
                        *is_streaming
                            && full_prose.is_empty()
                            && !*has_work
                            && self.bridge.read(cx).active_session_launch_state().is_none(),
                        |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .text_size(px(TYPE_UI))
                                    .text_color(self.active_status_color(t))
                                    .child(MonolithIndicator::render(
                                        format!("footer-monolith-{id}"),
                                        t,
                                        16.0,
                                        MonolithState::Working,
                                        self.motion_reduce,
                                    ))
                                    .child("Thinking…"),
                            )
                        },
                    )
                    .when_some(error.as_ref(), |el, err| {
                        let retry_el = retry_prompt_for_error.clone().map(|rp| {
                            let btn_id = SharedString::from(format!("footer-error-retry-{id}"));
                            StudioButton::new(
                                btn_id,
                                "Retry",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Refresh),
                                is_turn_running_for_footer,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    let _ = b.retry_prompt_for_turn(rp.clone(), cx);
                                });
                            }))
                            .into_any_element()
                        });
                        el.child(StudioCallout::render(
                            t,
                            CalloutTone::Error,
                            "Turn failed",
                            Some(err.clone().into()),
                            retry_el,
                        ))
                    })
                    .when_some(action_strip, |el, strip| el.child(strip))
                    .into_any_element()
            }
            TranscriptItem::AssistantTurn {
                id,
                turn_id,
                work,
                prose,
                is_streaming,
                error,
            } => {
                let full_prose = prose.clone();
                let menu_prose = prose.clone();
                let menu_md = prose.clone();
                let menu_preview = prose.clone();
                let group_name = SharedString::from(format!("asst-msg-{id}"));
                let is_latest = !*is_streaming
                    && self.latest_settled_assistant_turn_id() == Some(turn_id.as_str());
                let trigger_prompt = if !*is_streaming {
                    self.trigger_user_prompt_for_item(idx)
                } else {
                    None
                };
                let retry_prompt_for_turn = trigger_prompt.clone();
                let is_turn_running_for_turn = self.bridge.read(cx).is_active_turn_running();
                let action_strip = if !*is_streaming {
                    self.render_assistant_action_strip(
                        super::actions::AssistantActions {
                            id,
                            turn_id,
                            full_markdown: full_prose,
                            trigger_prompt,
                            is_latest,
                            group_name: group_name.clone(),
                        },
                        t,
                        cx,
                    )
                } else {
                    None
                };
                let cached_blocks = if prose.is_empty() {
                    Vec::new()
                } else {
                    self.md_cache.parse_incremental(prose, t).blocks
                };
                let work_el = work.as_deref().map(|w| {
                    let sel_ctx = self.make_selection_context(idx, t);
                    self.render_work_summary(w, mode, false, Some(&sel_ctx), t, cx)
                });
                let md_el = if !cached_blocks.is_empty() {
                    let sel_ctx = self.make_selection_context(idx, t);
                    let opts = MarkdownRenderOptions {
                        copied_key: self.copied_key.as_deref(),
                        wrapped_keys: Some(&self.wrapped_code_blocks),
                        on_copy_code: &self.md_on_copy_code,
                        on_run_code: Some(&self.md_on_run_code),
                        on_toggle_wrap: Some(&self.md_on_toggle_wrap),
                        on_code_context_menu: Some(&self.md_on_code_menu),
                        resolve_file_path: Some(&self.md_resolve_file_path),
                        on_open_file: Some(&self.md_on_open_file),
                        selection: Some(&sel_ctx),
                        tail_fade: None,
                    };
                    Some(render_cached_markdown_blocks(id, &cached_blocks, t, &opts))
                } else {
                    None
                };
                let has_code_or_artifact = cached_blocks.iter().any(|cb| {
                    cb.blocks
                        .iter()
                        .any(|b| matches!(b, crate::markdown::MdBlock::CodeBlock { .. }))
                }) || prose.len() > 240;
                let extracted_plan = if !*is_streaming {
                    extract_structured_plan(id, prose)
                } else {
                    None
                };
                let plan_approved = extracted_plan
                    .as_ref()
                    .is_some_and(|p| self.bridge.read(cx).approved_plan_ids.contains(&p.id));
                let file_change_strip = if !*is_streaming {
                    work.as_deref()
                        .filter(|w| !w.file_changes.is_empty())
                        .map(|w| self.render_turn_checkpoint_card(turn_id, w, t, cx))
                } else {
                    None
                };
                let artifacts_strip = if !*is_streaming {
                    self.render_referenced_artifacts_strip(id, prose, work.as_deref(), t, cx)
                } else {
                    None
                };

                div()
                    .group(group_name.clone())
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .when(!menu_prose.is_empty(), |el| {
                        el.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let c_copy =
                                    this.selected_text().unwrap_or_else(|| menu_prose.clone());
                                let c_resp = menu_prose.clone();
                                let c_md = menu_md.clone();
                                let c_prev = menu_preview.clone();
                                let bridge_prev = this.bridge.clone();
                                let mut entries = vec![
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new("asst-copy", "Copy", move |_, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                c_copy.clone(),
                                            ));
                                        })
                                        .with_shortcut("Ctrl+C")
                                        .with_icon(StudioIcon::Copy),
                                    ),
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "asst-copy-response",
                                            "Copy Response",
                                            move |_, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    c_resp.clone(),
                                                ));
                                            },
                                        )
                                        .with_icon(StudioIcon::Copy),
                                    ),
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "asst-copy-md",
                                            "Copy as Markdown",
                                            move |_, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    c_md.clone(),
                                                ));
                                            },
                                        )
                                        .with_icon(StudioIcon::Code),
                                    ),
                                ];
                                if has_code_or_artifact {
                                    entries.push(ContextMenuEntry::Separator);
                                    entries.push(ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "asst-open-preview",
                                            "Open in Preview",
                                            move |_, cx| {
                                                bridge_prev.update(cx, |b, cx| {
                                                    b.open_inline_preview(
                                                        "response.md".into(),
                                                        c_prev.clone(),
                                                        Some("markdown".into()),
                                                        cx,
                                                    );
                                                });
                                            },
                                        )
                                        .with_icon(StudioIcon::File),
                                    ));
                                }
                                this.show_context_menu(ev.position, entries, window, cx);
                            }),
                        )
                    })
                    .when_some(work_el, |el, w_el| el.child(w_el))
                    .when_some(md_el, |el, m_el| el.child(m_el))
                    .when_some(extracted_plan, |el, plan| {
                        el.child(self.render_plan_card(&plan, plan_approved, None, t, cx))
                    })
                    .when_some(file_change_strip, |el, strip| el.child(strip))
                    .when_some(artifacts_strip, |el, strip| el.child(strip))
                    .when(
                        *is_streaming
                            && prose.is_empty()
                            && work.is_none()
                            && self.bridge.read(cx).active_session_launch_state().is_none(),
                        |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .text_size(px(TYPE_UI))
                                    .text_color(self.active_status_color(t))
                                    .child(MonolithIndicator::render(
                                        format!("turn-monolith-{id}"),
                                        t,
                                        16.0,
                                        MonolithState::Working,
                                        self.motion_reduce,
                                    ))
                                    .child("Thinking…"),
                            )
                        },
                    )
                    .when_some(error.as_ref(), |el, err| {
                        let retry_el = retry_prompt_for_turn.clone().map(|rp| {
                            let btn_id = SharedString::from(format!("turn-error-retry-{id}"));
                            StudioButton::new(
                                btn_id,
                                "Retry",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Refresh),
                                is_turn_running_for_turn,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    let _ = b.retry_prompt_for_turn(rp.clone(), cx);
                                });
                            }))
                            .into_any_element()
                        });
                        el.child(StudioCallout::render(
                            t,
                            CalloutTone::Error,
                            "Turn failed",
                            Some(err.clone().into()),
                            retry_el,
                        ))
                    })
                    .when_some(action_strip, |el, strip| el.child(strip))
                    .into_any_element()
            }
            TranscriptItem::ApprovalCard { approval, .. } => {
                self.render_approval_card(approval, t, cx)
            }
            TranscriptItem::UserQuestionCard { question, .. } => {
                let (step_idx, step_total) = self
                    .current_items(cx)
                    .2
                    .iter()
                    .filter_map(|it| match it {
                        TranscriptItem::UserQuestionCard { question: q, .. } => {
                            Some(q.approval_id.as_str().to_string())
                        }
                        _ => None,
                    })
                    .enumerate()
                    .fold((0, 0), |(found, count), (i, id)| {
                        let next_found = if id == question.approval_id.as_str() {
                            i
                        } else {
                            found
                        };
                        (next_found, count + 1)
                    });
                self.render_question_card(question, step_idx, step_total.max(1), cx)
            }
        };

        let is_last_item = idx + 1 == self.cached_items.len();
        let (pt_px, pb_px) = match item {
            TranscriptItem::UserMessage { .. } => (16.0, if is_last_item { 28.0 } else { 10.0 }),
            TranscriptItem::AssistantBlock {
                is_first_in_turn, ..
            } => (
                if *is_first_in_turn { 10.0 } else { 5.5 },
                if is_last_item { 28.0 } else { 5.5 },
            ),
            TranscriptItem::AssistantWork { .. } => (8.0, if is_last_item { 28.0 } else { 4.0 }),
            TranscriptItem::AssistantReasoningStep { .. } => {
                (2.0, if is_last_item { 28.0 } else { 2.0 })
            }
            TranscriptItem::AssistantFooter { .. } => (4.0, if is_last_item { 28.0 } else { 10.0 }),
            _ => (8.0, if is_last_item { 28.0 } else { 8.0 }),
        };
        div()
            .w_full()
            .px(px(SPACE_6))
            .pt(px(pt_px))
            .pb(px(pb_px))
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(760.0))
                    .min_w_0()
                    .when(is_search_match, |el| {
                        el.rounded(px(RADIUS_SM)).bg(if is_active_search_match {
                            t.tint_accent
                        } else {
                            t.surface
                        })
                    })
                    .child(inner),
            )
            .into_any_element()
    }
}
