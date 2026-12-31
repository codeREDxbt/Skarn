use super::*;

impl ComposerView {
    pub(super) fn clear_input(&mut self, window: &mut Window) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_y = px(0.0);
        self.scroll_to_caret = true;
        window.notify_text_input_changed(&self.focus_handle);
    }

    pub(super) fn send_prompt(
        &mut self,
        _: &SendPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.active_popover {
            Some(ActivePopover::Mention) if !self.mention_items.is_empty() => {
                if let Some(item) = self.mention_items.get(self.completion_index).cloned() {
                    self.apply_mention(&item, window, cx);
                    return;
                }
            }
            Some(ActivePopover::Slash) if !self.slash_items.is_empty() => {
                if let Some(item) = self.slash_items.get(self.completion_index).cloned() {
                    self.apply_slash(&item, window, cx);
                    return;
                }
            }
            _ => {}
        }
        self.submit_current_prompt(window, cx);
    }

    pub(super) fn add_pending_image(
        &mut self,
        attachment: PendingImageAttachment,
        cx: &mut Context<Self>,
    ) {
        if self.pending_images.len() >= MAX_IMAGES_PER_MESSAGE {
            self.bridge.update(cx, |b, cx| {
                b.push_toast(
                    ToastTone::Warn,
                    "Image limit reached",
                    Some(format!(
                        "You can attach up to {MAX_IMAGES_PER_MESSAGE} images per message."
                    )),
                    None,
                    cx,
                );
            });
            return;
        }
        self.bridge.read(cx).persist_pending_image(&attachment);
        self.pending_images.push(attachment);
        cx.notify();
    }

    pub(super) fn remove_pending_image(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self.pending_images.iter().position(|img| img.id == id) {
            let removed = self.pending_images.remove(pos);
            self.bridge.read(cx).remove_pending_image(&removed.id);
            cx.notify();
        }
    }

    pub(super) fn remove_pending_file(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self.pending_files.iter().position(|f| f.id == id) {
            self.pending_files.remove(pos);
            cx.notify();
        }
    }

    pub(super) fn queue_prompt(
        &mut self,
        _: &QueuePrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.enqueue_current_prompt(window, cx);
    }

    fn clear_composer_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.pending_images.clear();
        self.pending_files.clear();
        self.pending_snippets.clear();
        self.set_active_popover(None, cx.reduce_motion());
        self.undo_stack.clear();
        self.bridge.update(cx, |b, _| {
            b.reply_target = None;
            b.pending_composer_focus = false;
        });
        window.notify_text_input_changed(&self.focus_handle);
    }

    pub(super) fn enqueue_current_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_text = self.content.to_string();
        let reply_to = self.bridge.read(cx).active_reply_target().cloned();
        let has_images = !self.pending_images.is_empty();
        let has_files = !self.pending_files.is_empty();
        let has_snippets = !self.pending_snippets.is_empty();
        if raw_text.trim().is_empty() && !has_images && !has_files && !has_snippets {
            return;
        }
        let is_running = self.bridge.read(cx).is_active_turn_running();
        if !is_running {
            self.submit_current_prompt(window, cx);
            return;
        }
        let Some(session_id) = self.bridge.read(cx).active_session_id.clone() else {
            self.bridge.update(cx, |b, cx| {
                b.push_toast(
                    ToastTone::Error,
                    "No active session",
                    Some("Draft preserved in composer.".into()),
                    None,
                    cx,
                );
            });
            return;
        };
        let images = self.pending_images.clone();
        let files = self.pending_files.clone();
        let snippets = self.pending_snippets.clone();
        let queued_id = self.bridge.update(cx, |b, cx| {
            b.enqueue_prompt(session_id, raw_text, reply_to, images, files, snippets, cx)
        });
        if queued_id.is_some() {
            // Zero-Loss Invariant: clear composer only AFTER the prompt is safely queued.
            self.clear_composer_draft(window, cx);
        }
        cx.notify();
    }

    pub(super) fn cancel_edit_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.saved_draft_before_edit.take();
        self.bridge.update(cx, |b, cx| b.clear_edit_target(cx));
        if let Some(draft) = saved {
            let len = draft.text.len();
            self.content = draft.text.into();
            self.selected_range = len..len;
            self.selection_reversed = false;
            self.marked_range = None;
            self.scroll_y = px(0.0);
            self.scroll_to_caret = true;
            self.pending_images = draft.images;
            self.pending_files = draft.files;
            self.pending_snippets = draft.snippets;
            self.undo_stack.clear();
            let reply = draft.reply_to;
            self.bridge.update(cx, |b, cx| {
                if let Some(r) = reply {
                    b.set_reply_target(r.turn_id, r.full_text, cx);
                } else {
                    b.clear_reply_target(cx);
                }
            });
            self.set_active_popover(None, cx.reduce_motion());
            window.notify_text_input_changed(&self.focus_handle);
        }
        cx.notify();
    }

    pub(super) fn submit_current_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_text = self.content.to_string();
        let has_images = !self.pending_images.is_empty();
        let has_files = !self.pending_files.is_empty();
        let has_snippets = !self.pending_snippets.is_empty();
        if raw_text.trim().is_empty() && !has_images && !has_files && !has_snippets {
            return;
        }
        if has_images && !self.bridge.read(cx).active_model_supports_vision() {
            // Keep draft & attachments intact; inline StudioCallout explains why send is blocked.
            cx.notify();
            return;
        }
        let edit_target = self.bridge.read(cx).active_edit_target().cloned();
        let reply_to = self.bridge.read(cx).active_reply_target().cloned();
        let (is_running, can_steer, active_sid) = self.bridge.read_with(cx, |b, _| {
            (
                b.is_active_turn_running(),
                b.can_steer_active_turn(),
                b.active_session_id.clone(),
            )
        });
        if let Some(edit) = edit_target {
            if is_running {
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Warn,
                        "Stop the current run before editing an earlier prompt",
                        None,
                        None,
                        cx,
                    );
                });
                return;
            }
            let prompt =
                format_prompt_with_reply_and_snippets(&raw_text, None, &self.pending_snippets);
            let mut attachments = self
                .pending_images
                .iter()
                .map(|img| img.to_attachment_dto())
                .collect::<Vec<_>>();
            attachments.extend(self.pending_files.iter().map(|f| f.to_attachment_dto()));
            let edit_res = self.bridge.update(cx, |b, cx| {
                b.edit_message_checked(edit.session_id, edit.message_id, prompt, attachments, cx)
            });
            match edit_res {
                Ok(()) => {
                    self.saved_draft_before_edit = None;
                    self.clear_composer_draft(window, cx);
                }
                Err(err) => {
                    self.bridge.update(cx, |b, cx| {
                        b.push_toast(
                            ToastTone::Error,
                            "Prompt could not be updated",
                            Some(err),
                            None,
                            cx,
                        );
                    });
                }
            }
            cx.notify();
            return;
        }
        if is_running {
            let images = self.pending_images.clone();
            let files = self.pending_files.clone();
            let snippets = self.pending_snippets.clone();
            if can_steer {
                let steer_res = self.bridge.update(cx, |b, cx| {
                    b.steer_turn_with_context(
                        raw_text.clone(),
                        reply_to.clone(),
                        images.clone(),
                        files.clone(),
                        snippets.clone(),
                        cx,
                    )
                });
                if steer_res.is_ok() {
                    // Zero-Loss Invariant: clear only after runtime accepted the steer.
                    self.clear_composer_draft(window, cx);
                    cx.notify();
                    return;
                }
            }
            // Active turn cannot accept live steering (or steer fell back):
            // auto-enqueue into the per-session Follow-Up Queue instead of dropping!
            if let Some(sid) = active_sid {
                let queued_id = self.bridge.update(cx, |b, cx| {
                    let id = b.enqueue_prompt(sid, raw_text, reply_to, images, files, snippets, cx);
                    if id.is_some() {
                        b.push_toast(
                            ToastTone::Info,
                            "Queued for after current turn",
                            None,
                            None,
                            cx,
                        );
                    }
                    id
                });
                if queued_id.is_some() {
                    self.clear_composer_draft(window, cx);
                }
            } else {
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Error,
                        "Could not queue prompt",
                        Some("No active session. Draft preserved.".into()),
                        None,
                        cx,
                    );
                });
            }
            cx.notify();
            return;
        }
        let prompt = format_prompt_with_reply_and_snippets(
            &raw_text,
            reply_to.as_ref(),
            &self.pending_snippets,
        );
        let mut attachments = self
            .pending_images
            .iter()
            .map(|img| img.to_attachment_dto())
            .collect::<Vec<_>>();
        attachments.extend(self.pending_files.iter().map(|f| f.to_attachment_dto()));
        let send_res = self.bridge.update(cx, |b, cx| {
            b.send_prompt_with_attachments_checked(prompt, attachments, cx)
        });
        match send_res {
            Ok(()) => {
                // Zero-Loss Invariant: clear only after dispatch succeeded.
                self.clear_composer_draft(window, cx);
            }
            Err(err) => {
                // Preserve draft, reply_to, images, and snippets intact on failure.
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Error,
                        "Message could not be sent",
                        Some(err),
                        None,
                        cx,
                    );
                });
            }
        }
        cx.notify();
    }

    pub(super) fn cancel_turn(
        &mut self,
        _: &CancelTurn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_popover == Some(ActivePopover::Model) && self.model_flyout_target.is_some() {
            self.model_flyout_target = None;
            self.model_flyout_narrow_in_level2 = false;
            self.model_search_query.clear();
            cx.notify();
            return;
        }
        if self.active_popover.is_some() {
            self.set_active_popover(None, cx.reduce_motion());
            cx.notify();
            return;
        }
        if self.pending_trust_prompt_mode.is_none()
            && self.bridge.read(cx).active_edit_target().is_some()
        {
            self.cancel_edit_mode(window, cx);
            return;
        }
        if self.pending_trust_prompt_mode.is_none()
            && self.bridge.read(cx).active_reply_target().is_some()
        {
            self.bridge.update(cx, |b, cx| b.clear_reply_target(cx));
            return;
        }
        self.bridge.update(cx, |b, cx| b.stop_active_turn(cx));
    }

    pub(super) fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    pub(super) fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    pub(super) fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_popover {
            Some(ActivePopover::Mention) if !self.mention_items.is_empty() => {
                self.completion_index = self.completion_index.saturating_sub(1);
                cx.notify();
                return;
            }
            Some(ActivePopover::Slash) if !self.slash_items.is_empty() => {
                self.completion_index = self.completion_index.saturating_sub(1);
                let child_ix = slash_scroll_child_index(&self.slash_items, self.completion_index);
                self.slash_popup_scroll.scroll_to_item(child_ix);
                cx.notify();
                return;
            }
            _ => {}
        }
        if let Some(pos) = self.position_for_byte(self.cursor_offset()) {
            let target = point(pos.x, pos.y - self.last_line_height * 0.5);
            let idx = self.index_for_mouse_position(target);
            self.move_to(idx, window, cx);
        }
    }

    pub(super) fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_popover {
            Some(ActivePopover::Mention) if !self.mention_items.is_empty() => {
                self.completion_index =
                    (self.completion_index + 1).min(self.mention_items.len() - 1);
                cx.notify();
                return;
            }
            Some(ActivePopover::Slash) if !self.slash_items.is_empty() => {
                self.completion_index = (self.completion_index + 1).min(self.slash_items.len() - 1);
                let child_ix = slash_scroll_child_index(&self.slash_items, self.completion_index);
                self.slash_popup_scroll.scroll_to_item(child_ix);
                cx.notify();
                return;
            }
            _ => {}
        }
        if let Some(pos) = self.position_for_byte(self.cursor_offset()) {
            let target = point(pos.x, pos.y + self.last_line_height * 1.5);
            let idx = self.index_for_mouse_position(target);
            self.move_to(idx, window, cx);
        }
    }

    pub(super) fn select_left(
        &mut self,
        _: &SelectLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    pub(super) fn select_right(
        &mut self,
        _: &SelectRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    pub(super) fn select_all(
        &mut self,
        _: &SelectAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let line_start = self.content[..cursor].rfind('\n').map_or(0, |i| i + 1);
        self.move_to(line_start, window, cx);
    }

    pub(super) fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let line_end = self.content[cursor..]
            .find('\n')
            .map_or(self.content.len(), |i| cursor + i);
        self.move_to(line_end, window, cx);
    }

    pub(super) fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    pub(super) fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if next == self.cursor_offset() {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    pub(super) fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        // 1. Prefer clipboard image captures (Windows Snipping Tool / CF_DIB / BMP / PNG).
        for entry in item.entries() {
            if let ClipboardEntry::Image(clip_img) = entry {
                match from_clipboard_image(clip_img) {
                    Ok(att) => {
                        self.add_pending_image(att, cx);
                    }
                    Err(err) => {
                        self.bridge.update(cx, |b, cx| {
                            b.push_toast(
                                ToastTone::Error,
                                "Could not paste image",
                                Some(err),
                                None,
                                cx,
                            );
                        });
                    }
                }
                return;
            }
        }
        // 2. Check Explorer-copied file/image paths before falling back to text paste.
        let mut pasted_paths = Vec::new();
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(ext_paths) = entry {
                pasted_paths.extend(ext_paths.0.iter().cloned());
            }
        }
        if !pasted_paths.is_empty() {
            self.attach_paths(pasted_paths, cx);
            return;
        }
        // 3. Fallback to smart plain-text paste (large-paste guard + script auto-fencing).
        if let Some(text) = item.text() {
            self.apply_smart_text_paste(&text, false, window, cx);
        }
    }

    pub(super) fn paste_raw(&mut self, _: &PasteRaw, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        if let Some(text) = item.text() {
            self.apply_smart_text_paste(&text, true, window, cx);
        }
    }

    pub(super) fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    pub(super) fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    pub(super) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    pub(super) fn on_mouse_up(
        &mut self,
        _: &MouseUpEvent,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.is_selecting = false;
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    pub(super) fn on_scroll_wheel(
        &mut self,
        event: &gpui::ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let max_scroll = (self.total_content_height - self.last_viewport_height).max(px(0.0));
        if f32::from(max_scroll) <= 0.5 {
            return;
        }
        let delta_y = event.delta.pixel_delta(self.last_line_height).y;
        let next = (self.scroll_y - delta_y).clamp(px(0.0), max_scroll);
        if (next - self.scroll_y).abs() > px(0.25) {
            self.scroll_y = next;
            self.scroll_to_caret = false;
            cx.notify();
        }
    }

    fn paste_clipboard_image_only(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        for entry in item.entries() {
            if let ClipboardEntry::Image(clip_img) = entry {
                match from_clipboard_image(clip_img) {
                    Ok(att) => self.add_pending_image(att, cx),
                    Err(err) => {
                        self.bridge.update(cx, |b, cx| {
                            b.push_toast(
                                ToastTone::Error,
                                "Could not paste image",
                                Some(err),
                                None,
                                cx,
                            );
                        });
                    }
                }
                return;
            }
        }
        let mut pasted_paths = Vec::new();
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(ext_paths) = entry {
                pasted_paths.extend(ext_paths.0.iter().cloned());
            }
        }
        if !pasted_paths.is_empty() {
            self.attach_paths(pasted_paths, cx);
        }
    }

    pub(super) fn open_context_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let has_sel = !self.selected_range.is_empty();
        let has_text = !self.content.is_empty();
        let (has_clip_text, has_clip_image) = cx
            .read_from_clipboard()
            .map(|item| {
                let text = item.text().is_some_and(|t| !t.is_empty());
                let img = item.entries().iter().any(|entry| match entry {
                    ClipboardEntry::Image(_) => true,
                    ClipboardEntry::ExternalPaths(p) => !p.0.is_empty(),
                    _ => false,
                });
                (text, img)
            })
            .unwrap_or((false, false));

        let this_cut = cx.entity().clone();
        let this_copy = this_cut.clone();
        let this_paste = this_cut.clone();
        let this_paste_img = this_cut.clone();
        let this_select_all = this_cut.clone();
        let this_clear = this_cut.clone();
        let this_dismiss = this_cut.clone();

        let mut entries = vec![
            ContextMenuEntry::Action(
                ContextMenuItem::new("composer-cut", "Cut", move |w, cx| {
                    this_cut.update(cx, |s, cx| s.cut(&Cut, w, cx));
                })
                .with_shortcut("Ctrl+X")
                .disabled(!has_sel),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("composer-copy", "Copy", move |w, cx| {
                    this_copy.update(cx, |s, cx| s.copy(&Copy, w, cx));
                })
                .with_icon(StudioIcon::Copy)
                .with_shortcut("Ctrl+C")
                .disabled(!has_sel),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("composer-paste", "Paste", move |w, cx| {
                    this_paste.update(cx, |s, cx| s.paste(&Paste, w, cx));
                })
                .with_shortcut("Ctrl+V")
                .disabled(!has_clip_text && !has_clip_image),
            ),
        ];

        if has_clip_image {
            entries.push(ContextMenuEntry::Action(
                ContextMenuItem::new("composer-paste-image", "Paste Image", move |_, cx| {
                    this_paste_img.update(cx, |s, cx| s.paste_clipboard_image_only(cx));
                })
                .with_icon(StudioIcon::Image),
            ));
        }

        entries.push(ContextMenuEntry::Separator);
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("composer-select-all", "Select All", move |w, cx| {
                this_select_all.update(cx, |s, cx| s.select_all(&SelectAll, w, cx));
            })
            .with_shortcut("Ctrl+A")
            .disabled(!has_text),
        ));
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("composer-clear", "Clear", move |w, cx| {
                this_clear.update(cx, |s, cx| {
                    s.clear_input(w);
                    cx.notify();
                });
            })
            .with_icon(StudioIcon::Trash)
            .disabled(!has_text),
        ));

        let theme = self.theme(cx);
        let return_focus = Some(self.focus_handle.clone());
        let menu = cx.new(|cx| {
            StudioContextMenu::open(
                theme,
                event.position,
                entries,
                return_focus,
                move |_, cx| {
                    this_dismiss.update(cx, |s, cx| {
                        s.context_menu = None;
                        cx.notify();
                    });
                },
                window,
                cx,
            )
        });
        self.context_menu = Some(menu);
        cx.notify();
    }
}
