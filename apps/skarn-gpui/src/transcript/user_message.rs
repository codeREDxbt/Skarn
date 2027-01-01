use super::*;

const USER_PROMPT_CLAMP_MAX_LINES: usize = 6;
const USER_PROMPT_CLAMP_MAX_CHARS: usize = 460;
const USER_PROMPT_PREVIEW_LINES: usize = 7;

/// Return `Some(clamped_preview)` when a user prompt exceeds `> 6` newlines or
/// `> 460` characters, slicing strictly at UTF-8 char boundaries.
pub(super) fn clamp_user_prompt_preview(text: &str) -> Option<String> {
    let newline_count = text.bytes().filter(|&b| b == b'\n').count();
    let char_count = text.chars().count();
    if newline_count <= USER_PROMPT_CLAMP_MAX_LINES && char_count <= USER_PROMPT_CLAMP_MAX_CHARS {
        return None;
    }

    let mut end_byte = text.len();
    if newline_count >= USER_PROMPT_PREVIEW_LINES {
        let mut seen = 0usize;
        for (bi, b) in text.bytes().enumerate() {
            if b == b'\n' {
                seen += 1;
                if seen == USER_PROMPT_PREVIEW_LINES {
                    end_byte = bi;
                    break;
                }
            }
        }
    }
    let line_clipped = &text[..end_byte];
    let final_slice = if line_clipped.chars().count() > USER_PROMPT_CLAMP_MAX_CHARS {
        let char_end = line_clipped
            .char_indices()
            .nth(USER_PROMPT_CLAMP_MAX_CHARS)
            .map(|(bi, _)| bi)
            .unwrap_or(line_clipped.len());
        let prefix = &line_clipped[..char_end];
        let safe_cut = prefix
            .rfind(char::is_whitespace)
            .filter(|&pos| char_end.saturating_sub(pos) <= 80 && pos > 0)
            .unwrap_or(char_end);
        prefix[..safe_cut].trim_end()
    } else {
        line_clipped.trim_end()
    };

    if final_slice.len() >= text.trim_end().len() {
        return None;
    }
    Some(format!("{final_slice}…"))
}

impl TranscriptView {
    fn get_or_decode_image(&mut self, dto: &MessageImageAttachmentDto) -> Option<PreviewImageData> {
        if let Some(cached) = self.image_cache.get(&dto.id) {
            return Some(cached.clone());
        }
        let decoded = preview_from_message_dto(dto).ok()?;
        // Bound cache softly if an unusually huge session loads hundreds of images.
        if self.image_cache.len() >= 128 {
            if let Some(first_key) = self.image_cache.keys().next().cloned() {
                self.image_cache.remove(&first_key);
            }
        }
        self.image_cache.insert(dto.id.clone(), decoded.clone());
        Some(decoded)
    }

    fn render_user_images(
        &mut self,
        images: &[MessageImageAttachmentDto],
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if images.is_empty() {
            return None;
        }
        let mut decoded_items = Vec::with_capacity(images.len());
        for dto in images {
            if let Some(preview) = self.get_or_decode_image(dto) {
                decoded_items.push(preview);
            }
        }
        if decoded_items.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap(px(SPACE_2))
                .children(decoded_items.into_iter().map(|preview| {
                    let id = preview.id.clone();
                    let click_data = preview.clone();
                    let popout_data = preview.clone();
                    let meta_lbl = format!(
                        "{}×{} · {}",
                        preview.width,
                        preview.height,
                        format_byte_size(preview.byte_size)
                    );
                    let group_name = SharedString::from(format!("tx-img-{id}"));

                    div()
                        .group(group_name.clone())
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(SPACE_HALF))
                        .child(
                            div()
                                .id(SharedString::from(format!("tx-thumb-{id}")))
                                .relative()
                                .w(px(88.0))
                                .h(px(66.0))
                                .rounded(px(RADIUS_SM))
                                .bg(t.well)
                                .border_1()
                                .border_color(t.grid_minor)
                                .hover(|s| s.border_color(t.pyrite))
                                .overflow_hidden()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let data = click_data.clone();
                                    this.bridge.update(cx, |b, cx| b.open_lightbox(data, cx));
                                }))
                                .child(
                                    img(preview.image_source())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("tx-popout-{id}")))
                                        .opacity(0.75)
                                        .group_hover(group_name, |s| s.opacity(1.0))
                                        .focus_visible(|s| s.opacity(1.0).border_color(t.pyrite))
                                        .absolute()
                                        .top(px(3.0))
                                        .right(px(3.0))
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .hover(|s| s.bg(t.surface_hover).border_color(t.pyrite))
                                        .active(|s| s.bg(t.surface_active))
                                        .tooltip(studio_tooltip(t, "Pop out image preview"))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let bridge = this.bridge.clone();
                                            let data = popout_data.clone();
                                            open_image_preview_window(data, bridge, cx);
                                        }))
                                        .child(icon(StudioIcon::PopOut, ICON_XS, t.ink_bright)),
                                ),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(meta_lbl),
                        )
                }))
                .into_any_element(),
        )
    }

    fn toggle_user_prompt_expanded(&mut self, msg_id: String, cx: &mut Context<Self>) {
        if !self.expanded_user_prompts.remove(&msg_id) {
            self.expanded_user_prompts.insert(msg_id.clone());
        }
        if let Some(idx) = self
            .cached_items
            .iter()
            .position(|it| matches!(it, TranscriptItem::UserMessage { id, .. } if id == &msg_id))
        {
            self.splice_preserving_scroll(idx..idx + 1, 1);
        }
        cx.notify();
    }

    pub(super) fn render_user_message(
        &mut self,
        idx: usize,
        id: &str,
        text: &str,
        images: &[MessageImageAttachmentDto],
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let copy_key = format!("user-{id}");
        let is_copied = self.copied_key.as_deref() == Some(copy_key.as_str());
        let copy_text = text.to_owned();
        let menu_copy_text = text.to_owned();
        let menu_reuse_text = text.to_owned();
        let edit_msg_id = id.to_owned();
        let edit_text = text.to_owned();
        let is_turn_running = self.bridge.read(cx).is_active_turn_running();
        let group_name = SharedString::from(format!("user-msg-{id}"));
        let rendered_images = self.render_user_images(images, t, cx);
        let clamped_preview = clamp_user_prompt_preview(text);
        let is_clamped = clamped_preview.is_some();
        let is_prompt_expanded = self.expanded_user_prompts.contains(id);
        let display_text = if !is_prompt_expanded {
            clamped_preview.unwrap_or_else(|| text.to_owned())
        } else {
            text.to_owned()
        };
        let toggle_prompt_id = id.to_owned();
        let bubble_sel_id = id.to_owned();

        div()
            .w_full()
            .flex()
            .justify_end()
            .child(
                div()
                    .group(group_name.clone())
                    .max_w(px(560.0))
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(SPACE_1))
                    .when_some(rendered_images, |el, strip| el.child(strip))
                    .when(!text.trim().is_empty(), |el| {
                        let text_sel_id = id.to_owned();
                        el.child(
                            div()
                                .debug_selector(move || {
                                    format!("user-prompt-bubble-{bubble_sel_id}")
                                })
                                .max_w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .items_start()
                                .justify_start()
                                .px(px(SPACE_3))
                                .py(px(SPACE_3))
                                .rounded(px(RADIUS_MD))
                                .bg(t.elevated)
                                .border_1()
                                .border_color(t.grid_minor)
                                .text_size(px(TYPE_BODY))
                                .line_height(lh_prose(TYPE_BODY))
                                .text_color(t.ink_bright)
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(
                                        move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            let c_text = this
                                                .selected_text()
                                                .unwrap_or_else(|| menu_copy_text.clone());
                                            let r_text = menu_reuse_text.clone();
                                            let bridge = this.bridge.clone();
                                            let entries = vec![
                                                ContextMenuEntry::Action(
                                                    ContextMenuItem::new(
                                                        "user-copy-msg",
                                                        "Copy",
                                                        move |_, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    c_text.clone(),
                                                                ),
                                                            );
                                                        },
                                                    )
                                                    .with_shortcut("Ctrl+C")
                                                    .with_icon(StudioIcon::Copy),
                                                ),
                                                ContextMenuEntry::Action(
                                                    ContextMenuItem::new(
                                                        "user-reuse-composer",
                                                        "Reuse in Composer",
                                                        move |_, cx| {
                                                            bridge.update(cx, |b, cx| {
                                                                b.queue_composer_mention(
                                                                    r_text.clone(),
                                                                    "Inserted into composer",
                                                                    cx,
                                                                );
                                                            });
                                                        },
                                                    )
                                                    .with_icon(StudioIcon::Undo),
                                                ),
                                            ];
                                            this.show_context_menu(
                                                ev.position,
                                                entries,
                                                window,
                                                cx,
                                            );
                                        },
                                    ),
                                )
                                .child(
                                    div()
                                        .debug_selector(move || {
                                            format!("user-prompt-text-{text_sel_id}")
                                        })
                                        .w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .child(SelectableText::plain(
                                            SharedString::from(format!("user-text-{id}")),
                                            display_text,
                                            FONT_UI,
                                            FontWeight::NORMAL,
                                            t.ink_bright,
                                            Some(&self.make_selection_context(idx, t)),
                                        )),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(SPACE_1))
                            .child(
                                div()
                                    .id(SharedString::from(format!("edit-user-{id}")))
                                    .debug_selector(|| "transcript-action-edit".to_string())
                                    .opacity(if is_turn_running { 0.45 } else { 0.72 })
                                    .when(!is_turn_running, |btn| {
                                        btn.group_hover(group_name.clone(), |s| s.opacity(1.0))
                                            .focus_visible(|s| s.opacity(1.0))
                                            .hover(|s| {
                                                s.bg(t.surface.alpha(0.55))
                                                    .text_color(t.ink_primary)
                                            })
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.bridge.update(cx, |b, cx| {
                                                    b.begin_edit_prompt(
                                                        edit_msg_id.clone(),
                                                        edit_text.clone(),
                                                        cx,
                                                    );
                                                });
                                            }))
                                    })
                                    .when(is_turn_running, |btn| btn.cursor_not_allowed())
                                    .tooltip(studio_tooltip(
                                        t,
                                        if is_turn_running {
                                            "Stop the current run before editing an earlier prompt"
                                        } else {
                                            "Edit prompt & rewind"
                                        },
                                    ))
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_muted)
                                    .child(icon(StudioIcon::Edit, ICON_SM, t.ink_muted))
                                    .child("Edit"),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("copy-user-{id}")))
                                    .debug_selector(|| "transcript-action-copy".to_string())
                                    .opacity(if is_copied { 1.0 } else { 0.72 })
                                    .group_hover(group_name, |s| s.opacity(1.0))
                                    .focus_visible(|s| s.opacity(1.0))
                                    .tooltip(studio_tooltip(t, "Copy prompt"))
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .hover(|s| {
                                        s.bg(t.surface.alpha(0.55)).text_color(t.ink_primary)
                                    })
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .text_size(px(TYPE_META))
                                    .text_color(if is_copied { t.ok } else { t.ink_muted })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_with_feedback(
                                            copy_key.clone(),
                                            copy_text.clone(),
                                            cx,
                                        );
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
                            .when(is_clamped, |row| {
                                row.child(
                                    div()
                                        .id(SharedString::from(format!("user-prompt-toggle-{id}")))
                                        .debug_selector(|| "user-prompt-toggle-expand".to_string())
                                        .h(px(20.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_2))
                                        .hover(|s| {
                                            s.bg(t.surface.alpha(0.55)).text_color(t.ink_primary)
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_muted)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_user_prompt_expanded(
                                                toggle_prompt_id.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(icon(
                                            if is_prompt_expanded {
                                                StudioIcon::ChevronUp
                                            } else {
                                                StudioIcon::ChevronDown
                                            },
                                            ICON_XS,
                                            t.ink_muted,
                                        ))
                                        .child(if is_prompt_expanded {
                                            "Show less"
                                        } else {
                                            "Show full message"
                                        }),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}
