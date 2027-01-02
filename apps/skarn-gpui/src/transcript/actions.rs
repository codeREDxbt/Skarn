use super::*;

pub(super) struct AssistantActions<'a> {
    pub id: &'a str,
    pub turn_id: &'a str,
    pub full_markdown: String,
    pub trigger_prompt: Option<String>,
    pub is_latest: bool,
    pub group_name: SharedString,
}

impl TranscriptView {
    /// Collect the full concatenated markdown prose for a turn across its flattened `AssistantBlock`s.
    pub(super) fn collect_turn_prose(&self, turn_id: &str) -> String {
        let mut parts: Vec<&str> = Vec::new();
        for item in self.cached_items.iter() {
            if let TranscriptItem::AssistantBlock {
                turn_id: tid,
                raw_markdown,
                ..
            } = item
            {
                if tid == turn_id {
                    parts.push(raw_markdown.as_str());
                }
            }
        }
        parts.join("\n\n")
    }

    /// Return the nearest preceding non-empty user prompt for an assistant item at `item_idx`.
    pub(super) fn trigger_user_prompt_for_item(&self, item_idx: usize) -> Option<String> {
        self.cached_items[..item_idx.min(self.cached_items.len())]
            .iter()
            .rev()
            .find_map(|item| match item {
                TranscriptItem::UserMessage { text, .. } if !text.trim().is_empty() => {
                    Some(text.clone())
                }
                _ => None,
            })
    }

    /// Return the turn ID of the latest settled/failed assistant response when no newer turn is streaming.
    pub(super) fn latest_settled_assistant_turn_id(&self) -> Option<&str> {
        for item in self.cached_items.iter().rev() {
            match item {
                TranscriptItem::AssistantWork { work, .. } if work.is_streaming => return None,
                TranscriptItem::AssistantBlock { turn_finished, .. } if !*turn_finished => {
                    return None;
                }
                TranscriptItem::AssistantFooter {
                    turn_id,
                    is_streaming,
                    ..
                }
                | TranscriptItem::AssistantTurn {
                    turn_id,
                    is_streaming,
                    ..
                } => {
                    return (!*is_streaming).then_some(turn_id.as_str());
                }
                _ => {}
            }
        }
        None
    }

    pub(super) fn render_assistant_action_strip(
        &self,
        actions: AssistantActions<'_>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let AssistantActions {
            id,
            turn_id,
            full_markdown,
            trigger_prompt,
            is_latest,
            group_name,
        } = actions;
        let has_text = !full_markdown.trim().is_empty();
        let has_retry = trigger_prompt.is_some();
        if !has_text && !has_retry {
            return None;
        }
        let copy_key = format!("asst-{id}");
        let is_copied = self.copied_key.as_deref() == Some(copy_key.as_str());
        let is_running = self.bridge.read(cx).is_active_turn_running();
        let always_visible = is_latest || is_copied;
        let copy_text = full_markdown.clone();
        let reply_text = full_markdown;
        let reply_turn_id = turn_id.to_string();

        Some(
            div()
                .id(SharedString::from(format!("asst-actions-{id}")))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_1))
                .opacity(if always_visible { 1.0 } else { 0.72 })
                .when(!always_visible, |el| {
                    el.group_hover(group_name, |s| s.opacity(1.0))
                        .focus_visible(|s| s.opacity(1.0))
                })
                .when(has_text, |row| {
                    row.child(
                        div()
                            .id(SharedString::from(format!("copy-asst-{id}")))
                            .debug_selector(|| "transcript-action-copy".to_string())
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_2))
                            .hover(|s| s.bg(t.surface.alpha(0.55)).text_color(t.ink_primary))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .text_size(px(TYPE_META))
                            .text_color(if is_copied { t.ok } else { t.ink_muted })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy_with_feedback(copy_key.clone(), copy_text.clone(), cx);
                            }))
                            .child(icon(
                                if is_copied {
                                    StudioIcon::Check
                                } else {
                                    StudioIcon::Copy
                                },
                                ICON_SM,
                                if is_copied { t.ok } else { t.ink_muted },
                            ))
                            .child(if is_copied { "Copied" } else { "Copy" }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("reply-asst-{id}")))
                            .debug_selector(|| "transcript-action-reply".to_string())
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_2))
                            .hover(|s| s.bg(t.surface.alpha(0.55)).text_color(t.ink_primary))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_muted)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    b.set_reply_target(
                                        reply_turn_id.clone(),
                                        reply_text.clone(),
                                        cx,
                                    );
                                });
                            }))
                            .child(icon(StudioIcon::Undo, ICON_SM, t.ink_muted))
                            .child("Reply"),
                    )
                })
                .when_some(trigger_prompt, |row, retry_prompt| {
                    row.child(
                        div()
                            .id(SharedString::from(format!("retry-asst-{id}")))
                            .debug_selector(|| "transcript-action-retry".to_string())
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_2))
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .text_size(px(TYPE_META))
                            .text_color(if is_running {
                                t.ink_disabled
                            } else {
                                t.ink_muted
                            })
                            .when(!is_running, |btn| {
                                btn.hover(|s| s.bg(t.surface.alpha(0.55)).text_color(t.ink_primary))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let dispatched = this.bridge.update(cx, |b, cx| {
                                            b.retry_prompt_for_turn(retry_prompt.clone(), cx)
                                        });
                                        if dispatched {
                                            this.live_follow = true;
                                            this.list_state.set_follow_mode(FollowMode::Tail);
                                            this.list_state.scroll_to_end();
                                            cx.notify();
                                        }
                                    }))
                            })
                            .child(icon(
                                StudioIcon::Refresh,
                                ICON_SM,
                                if is_running {
                                    t.ink_disabled
                                } else {
                                    t.ink_muted
                                },
                            ))
                            .child("Retry"),
                    )
                })
                .into_any_element(),
        )
    }
}
