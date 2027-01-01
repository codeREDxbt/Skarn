//! Mouse, scroll, context menu, action handlers, and IME input for `CodeEditorView`.

use std::ops::Range;

use gpui::{
    point, prelude::*, px, size, Bounds, ClipboardItem, Context, EntityInputHandler,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, UTF16Selection,
    Window,
};

use crate::ui::{
    context_menu::reveal_in_file_explorer, ContextMenuEntry, ContextMenuItem, StudioContextMenu,
    StudioIcon,
};

use super::{
    CodeEditorView, EditorBackspace, EditorCopy, EditorCut, EditorDelete, EditorDown, EditorEnd,
    EditorEnter, EditorHome, EditorLeft, EditorPageDown, EditorPageUp, EditorPaste, EditorRedo,
    EditorRight, EditorSave, EditorSelectAll, EditorSelectDown, EditorSelectEnd, EditorSelectHome,
    EditorSelectLeft, EditorSelectRight, EditorSelectUp, EditorTab, EditorTabDoc, EditorUndo,
    EditorUp, EditorWordLeft, EditorWordRight, EDITOR_GUTTER_WIDTH_PX, EDITOR_LINE_HEIGHT_PX,
    EDITOR_PAD_LEFT_PX, EDITOR_PAD_TOP_PX,
};

impl CodeEditorView {
    pub(super) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let pos = self.position_for_mouse(event.position);
        let shift = event.modifiers.shift;
        if let Some(doc) = self.active_doc_mut() {
            doc.cursor = pos;
            if !shift {
                doc.anchor = pos;
            }
        }
        self.is_selecting = true;
        cx.notify();
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_selecting {
            return;
        }
        let pos = self.position_for_mouse(event.position);
        if let Some(doc) = self.active_doc_mut() {
            if doc.cursor != pos {
                doc.cursor = pos;
                cx.notify();
            }
        }
    }

    pub(super) fn on_mouse_up(
        &mut self,
        _: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.is_selecting = false;
    }

    pub(super) fn open_context_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let (has_sel, rel_path) = match self.active_doc() {
            Some(doc) => (doc.has_selection(), Some(doc.path.clone())),
            None => (false, None),
        };
        let has_clip = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|t| !t.is_empty());
        let ws_root = self.bridge.read(cx).workspace_root().map(|s| s.to_string());
        let theme = self.bridge.read(cx).theme();

        let this_cut = cx.entity().clone();
        let this_copy = this_cut.clone();
        let this_paste = this_cut.clone();
        let this_sel = this_cut.clone();
        let this_save = this_cut.clone();
        let this_dismiss = this_cut.clone();
        let bridge_ctx = self.bridge.clone();

        let mut entries = vec![
            ContextMenuEntry::Action(
                ContextMenuItem::new("editor-cut", "Cut", move |w, cx| {
                    this_cut.update(cx, |v, cx| v.on_cut(&EditorCut, w, cx));
                })
                .with_shortcut("Ctrl+X")
                .disabled(!has_sel),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("editor-copy", "Copy", move |w, cx| {
                    this_copy.update(cx, |v, cx| v.on_copy(&EditorCopy, w, cx));
                })
                .with_icon(StudioIcon::Copy)
                .with_shortcut("Ctrl+C")
                .disabled(!has_sel),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("editor-paste", "Paste", move |w, cx| {
                    this_paste.update(cx, |v, cx| v.on_paste(&EditorPaste, w, cx));
                })
                .with_shortcut("Ctrl+V")
                .disabled(!has_clip),
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Action(
                ContextMenuItem::new("editor-select-all", "Select All", move |w, cx| {
                    this_sel.update(cx, |v, cx| v.on_select_all(&EditorSelectAll, w, cx));
                })
                .with_shortcut("Ctrl+A")
                .disabled(rel_path.is_none()),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("editor-save", "Save", move |w, cx| {
                    this_save.update(cx, |v, cx| v.on_save(&EditorSave, w, cx));
                })
                .with_icon(StudioIcon::Save)
                .with_shortcut("Ctrl+S")
                .disabled(rel_path.is_none()),
            ),
        ];

        if let Some(rel) = rel_path {
            let rel_copy = rel.clone();
            let rel_chat = rel.clone();
            let abs_for_reveal = ws_root.map(|r| std::path::PathBuf::from(r).join(&rel));
            let reveal_disabled = abs_for_reveal.is_none();
            entries.push(ContextMenuEntry::Separator);
            entries.push(ContextMenuEntry::Action(
                ContextMenuItem::new("editor-copy-rel", "Copy Relative Path", move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(rel_copy.clone()));
                })
                .with_icon(StudioIcon::Copy),
            ));
            entries.push(ContextMenuEntry::Action(
                ContextMenuItem::new("editor-reveal", "Reveal in File Explorer", move |_, _| {
                    if let Some(ref abs) = abs_for_reveal {
                        reveal_in_file_explorer(abs);
                    }
                })
                .with_icon(StudioIcon::Folder)
                .disabled(reveal_disabled),
            ));
            entries.push(ContextMenuEntry::Action(
                ContextMenuItem::new(
                    "editor-open-agents-ctx",
                    "Open in Agents Context (@file)",
                    move |_, cx| {
                        bridge_ctx.update(cx, |b, cx| {
                            b.queue_composer_mention(
                                format!("@{rel_chat}"),
                                "Added @file to Agents context",
                                cx,
                            );
                        });
                    },
                )
                .with_icon(StudioIcon::Spark),
            ));
        }

        let return_focus = Some(self.focus_handle.clone());
        let menu = cx.new(|cx| {
            StudioContextMenu::open(
                theme,
                event.position,
                entries,
                return_focus,
                move |_, cx| {
                    this_dismiss.update(cx, |v, cx| {
                        v.context_menu = None;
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

    pub(super) fn on_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let delta_y = f32::from(event.delta.pixel_delta(px(EDITOR_LINE_HEIGHT_PX)).y);
        let lines_delta = (delta_y / EDITOR_LINE_HEIGHT_PX).round() as isize;
        if lines_delta == 0 {
            return;
        }
        if let Some(doc) = self.active_doc_mut() {
            let max_top = doc.buffer.line_count().saturating_sub(1);
            if lines_delta > 0 {
                doc.scroll_top_line = doc.scroll_top_line.saturating_sub(lines_delta as usize);
            } else {
                doc.scroll_top_line =
                    (doc.scroll_top_line + lines_delta.unsigned_abs()).min(max_top);
            }
            cx.notify();
        }
    }

    // Actions
    pub(super) fn on_backspace(
        &mut self,
        _: &EditorBackspace,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.delete_backward();
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    pub(super) fn on_delete(&mut self, _: &EditorDelete, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.delete_forward();
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    pub(super) fn on_enter(&mut self, _: &EditorEnter, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.insert_newline_auto_indent();
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    pub(super) fn on_tab(&mut self, _: &EditorTab, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            let unit = doc.indent_unit();
            doc.replace_selection(unit);
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    pub(super) fn on_left(&mut self, _: &EditorLeft, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_left(false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    pub(super) fn on_right(&mut self, _: &EditorRight, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_right(false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    pub(super) fn on_up(&mut self, _: &EditorUp, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(-1, false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    pub(super) fn on_down(&mut self, _: &EditorDown, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(1, false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    pub(super) fn on_word_left(
        &mut self,
        _: &EditorWordLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_word_left();
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    pub(super) fn on_word_right(
        &mut self,
        _: &EditorWordRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_word_right();
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    pub(super) fn on_home(&mut self, _: &EditorHome, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_home(false);
        }
        cx.notify();
    }

    pub(super) fn on_end(&mut self, _: &EditorEnd, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_end(false);
        }
        cx.notify();
    }

    pub(super) fn on_page_up(&mut self, _: &EditorPageUp, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(-(vis as isize), false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    pub(super) fn on_page_down(
        &mut self,
        _: &EditorPageDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(vis as isize, false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    pub(super) fn on_select_left(
        &mut self,
        _: &EditorSelectLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_left(true);
        }
        cx.notify();
    }

    pub(super) fn on_select_right(
        &mut self,
        _: &EditorSelectRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_right(true);
        }
        cx.notify();
    }

    pub(super) fn on_select_up(
        &mut self,
        _: &EditorSelectUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(-1, true);
        }
        cx.notify();
    }

    pub(super) fn on_select_down(
        &mut self,
        _: &EditorSelectDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(1, true);
        }
        cx.notify();
    }

    pub(super) fn on_select_home(
        &mut self,
        _: &EditorSelectHome,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_home(true);
        }
        cx.notify();
    }

    pub(super) fn on_select_end(
        &mut self,
        _: &EditorSelectEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_end(true);
        }
        cx.notify();
    }

    pub(super) fn on_select_all(
        &mut self,
        _: &EditorSelectAll,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(doc) = self.active_doc_mut() {
            doc.select_all();
        }
        cx.notify();
    }

    pub(super) fn on_copy(&mut self, _: &EditorCopy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.active_doc().map(EditorTabDoc::selected_text) {
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    pub(super) fn on_cut(&mut self, _: &EditorCut, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            let text = doc.selected_text();
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                doc.replace_selection("");
                self.push_active_text_to_runtime(cx);
                cx.notify();
            }
        }
    }

    pub(super) fn on_paste(&mut self, _: &EditorPaste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let normalized = text.replace("\r\n", "\n");
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.replace_selection(&normalized);
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    pub(super) fn on_undo(&mut self, _: &EditorUndo, _: &mut Window, cx: &mut Context<Self>) {
        let changed = self.active_doc_mut().is_some_and(EditorTabDoc::undo);
        if changed {
            self.push_active_text_to_runtime(cx);
            cx.notify();
        }
    }

    pub(super) fn on_redo(&mut self, _: &EditorRedo, _: &mut Window, cx: &mut Context<Self>) {
        let changed = self.active_doc_mut().is_some_and(EditorTabDoc::redo);
        if changed {
            self.push_active_text_to_runtime(cx);
            cx.notify();
        }
    }

    pub(super) fn on_save(&mut self, _: &EditorSave, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_doc_id.clone() else {
            return;
        };
        // Ensure latest rope text is flushed to runtime before saving.
        self.push_active_text_to_runtime(cx);
        let saved = self.bridge.update(cx, |b, cx| b.save_buffer(&id, cx));
        if saved {
            if let Some(doc) = self.docs.get_mut(&id) {
                doc.saved_text = doc.buffer.text();
            }
        }
        cx.notify();
    }
}

impl EntityInputHandler for CodeEditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let doc = self.active_doc()?;
        let start = doc.utf16_to_char_idx(range_utf16.start);
        let end = doc.utf16_to_char_idx(range_utf16.end);
        let actual_start = doc.char_idx_to_utf16(start);
        let actual_end = doc.char_idx_to_utf16(end);
        *actual_range = Some(actual_start..actual_end);
        Some(
            doc.buffer
                .text()
                .chars()
                .skip(start)
                .take(end.saturating_sub(start))
                .collect(),
        )
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let doc = self.active_doc()?;
        let (a, b) = doc.selection_ordered();
        let s = doc.char_idx_to_utf16(doc.buffer.position_to_char(a));
        let e = doc.char_idx_to_utf16(doc.buffer.position_to_char(b));
        Some(UTF16Selection {
            range: s..e,
            reversed: doc.cursor < doc.anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.active_doc()?.marked_range.clone()
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.marked_range = None;
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            let range = range_utf16.or_else(|| doc.marked_range.take());
            if let Some(r) = range {
                let s = doc.buffer.char_to_position(doc.utf16_to_char_idx(r.start));
                let e = doc.buffer.char_to_position(doc.utf16_to_char_idx(r.end));
                doc.anchor = s;
                doc.cursor = e;
            }
            doc.replace_selection(new_text);
            doc.marked_range = None;
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(doc) = self.active_doc_mut() {
            let range = range_utf16.or_else(|| doc.marked_range.take());
            if let Some(r) = range {
                let s = doc.buffer.char_to_position(doc.utf16_to_char_idx(r.start));
                let e = doc.buffer.char_to_position(doc.utf16_to_char_idx(r.end));
                doc.anchor = s;
                doc.cursor = e;
            }
            let start_char = doc.buffer.position_to_char(doc.selection_ordered().0);
            let start_u16 = doc.char_idx_to_utf16(start_char);
            doc.replace_selection(new_text);
            let new_len_u16: usize = new_text.encode_utf16().count();
            doc.marked_range =
                (!new_text.is_empty()).then_some(start_u16..(start_u16 + new_len_u16));
            if let Some(sel) = new_selected_range_utf16 {
                let a = doc
                    .buffer
                    .char_to_position(doc.utf16_to_char_idx(start_u16 + sel.start));
                let b = doc
                    .buffer
                    .char_to_position(doc.utf16_to_char_idx(start_u16 + sel.end));
                doc.anchor = a;
                doc.cursor = b;
            }
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let doc = self.active_doc()?;
        let row = doc
            .cursor
            .line
            .saturating_sub(self.layout_cache.scroll_top_line);
        let y = bounds.top() + px(EDITOR_PAD_TOP_PX + (row as f32) * EDITOR_LINE_HEIGHT_PX);
        let x = bounds.left() + px(EDITOR_GUTTER_WIDTH_PX + EDITOR_PAD_LEFT_PX);
        Some(Bounds::new(
            point(x, y),
            size(px(2.0), px(EDITOR_LINE_HEIGHT_PX)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let pos = self.position_for_mouse(point);
        let doc = self.active_doc()?;
        Some(doc.char_idx_to_utf16(doc.buffer.position_to_char(pos)))
    }
}
