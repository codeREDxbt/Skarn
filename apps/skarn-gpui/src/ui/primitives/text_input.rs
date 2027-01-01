//! Stateful single-line `StudioTextInput` editing, selection, clipboard, and IME handler.

use std::ops::Range;

use gpui::{
    point, prelude::*, px, App, Bounds, ClipboardItem, Context, ElementId, Entity,
    EntityInputHandler, FocusHandle, Focusable, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, SharedString, UTF16Selection, Window, WrappedLine,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::StudioTheme;
use crate::ui::context_menu::{ContextMenuEntry, ContextMenuItem, StudioContextMenu};
use crate::ui::icons::StudioIcon;

use super::{
    InputBackspace, InputCancel, InputCopy, InputCut, InputDelete, InputEnd, InputHome, InputLeft,
    InputPaste, InputRight, InputSelectAll, InputSelectLeft, InputSelectRight, InputSubmit,
};

// ---------------------------------------------------------------------------
// StudioTextInput (Reusable single-line input with selection, clipboard, mask)
// ---------------------------------------------------------------------------

type OnChangeCb = Box<dyn Fn(&str, &mut Window, &mut App) + 'static>;
type OnSubmitCb = Box<dyn Fn(&str, &mut Window, &mut App) + 'static>;
type OnCancelCb = Box<dyn Fn(&mut Window, &mut App) + 'static>;

pub struct StudioTextInput {
    pub(super) id: ElementId,
    pub(super) theme: StudioTheme,
    pub(super) focus_handle: FocusHandle,
    pub(super) value: String,
    pub(super) placeholder: SharedString,
    masked: bool,
    pub(super) monospace: bool,
    pub(super) compact: bool,
    pub(super) selected_range: Range<usize>,
    selection_reversed: bool,
    pub(super) marked_range: Option<Range<usize>>,
    pub(super) last_line: Option<WrappedLine>,
    pub(super) last_line_height: Pixels,
    pub(super) last_bounds: Option<Bounds<Pixels>>,
    pub(super) scroll_x: Pixels,
    is_selecting: bool,
    pub(super) context_menu: Option<Entity<StudioContextMenu>>,
    on_change: Option<OnChangeCb>,
    on_submit: Option<OnSubmitCb>,
    on_cancel: Option<OnCancelCb>,
}

impl StudioTextInput {
    pub fn new(
        id: impl Into<ElementId>,
        placeholder: impl Into<SharedString>,
        theme: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id: id.into(),
            theme,
            focus_handle: cx.focus_handle(),
            value: String::new(),
            placeholder: placeholder.into(),
            masked: false,
            monospace: false,
            compact: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_line: None,
            last_line_height: px(18.0),
            last_bounds: None,
            scroll_x: px(0.0),
            is_selecting: false,
            context_menu: None,
            on_change: None,
            on_submit: None,
            on_cancel: None,
        }
    }

    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        let v = value.into();
        let len = v.len();
        self.value = v;
        self.selected_range = len..len;
        self
    }

    pub fn with_masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    pub fn with_monospace(mut self, mono: bool) -> Self {
        self.monospace = mono;
        self
    }

    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn on_change(mut self, cb: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Box::new(cb));
        self
    }

    pub fn on_submit(mut self, cb: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_submit = Some(Box::new(cb));
        self
    }

    pub fn on_cancel(mut self, cb: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Box::new(cb));
        self
    }

    pub fn set_theme(&mut self, theme: StudioTheme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            if let Some(menu) = &self.context_menu {
                menu.update(cx, |m, cx| m.set_theme(theme, cx));
            }
            cx.notify();
        }
    }

    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        if self.masked != masked {
            self.masked = masked;
            cx.notify();
        }
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn set_value(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        let v = value.into();
        let len = v.len();
        self.value = v;
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_x = px(0.0);
        cx.notify();
    }

    pub fn select_all_and_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.value.len();
        self.selection_reversed = false;
        self.focus_handle.focus(window, cx);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    pub(super) fn display_text(&self) -> String {
        if self.masked {
            "•".repeat(self.value.chars().count())
        } else {
            self.value.clone()
        }
    }

    pub(super) fn byte_to_display_offset(&self, byte_offset: usize) -> usize {
        if !self.masked {
            return byte_offset.min(self.value.len());
        }
        let clamped = byte_offset.min(self.value.len());
        let char_count = self.value[..clamped].chars().count();
        char_count * '•'.len_utf8()
    }

    fn display_to_byte_offset(&self, disp_offset: usize) -> usize {
        if !self.masked {
            return disp_offset.min(self.value.len());
        }
        let bullet_len = '•'.len_utf8();
        let target_chars = disp_offset / bullet_len;
        self.value
            .char_indices()
            .nth(target_chars)
            .map(|(i, _)| i)
            .unwrap_or(self.value.len())
    }

    pub(super) fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.value.len());
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.value.len());
        if self.selection_reversed {
            self.selected_range.start = clamped;
        } else {
            self.selected_range.end = clamped;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.value
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.value
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.value.len())
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.value.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.value.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn position_for_byte(&self, byte_index: usize) -> Option<Point<Pixels>> {
        let bounds = self.last_bounds?;
        let line = self.last_line.as_ref()?;
        let disp_ix = self.byte_to_display_offset(byte_index);
        let pos = line.position_for_index(disp_ix, self.last_line_height)?;
        Some(point(
            bounds.left() + pos.x - self.scroll_x,
            bounds.top() + pos.y,
        ))
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.value.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        let Some(line) = self.last_line.as_ref() else {
            return 0;
        };
        let rel_x = (position.x - bounds.left() + self.scroll_x).max(px(0.0));
        let disp_ix =
            match line.closest_index_for_position(point(rel_x, px(0.0)), self.last_line_height) {
                Ok(i) | Err(i) => i,
            };
        self.display_to_byte_offset(disp_ix)
    }

    fn notify_change(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_change {
            let val = self.value.clone();
            cb(&val, window, cx);
        }
    }

    pub(super) fn on_submit_action(
        &mut self,
        _: &InputSubmit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cb) = &self.on_submit {
            let val = self.value.clone();
            cb(&val, window, cx);
        }
    }

    pub(super) fn on_cancel_action(
        &mut self,
        _: &InputCancel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cb) = &self.on_cancel {
            cb(window, cx);
        }
    }

    pub(super) fn left(&mut self, _: &InputLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    pub(super) fn right(&mut self, _: &InputRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    pub(super) fn select_left(
        &mut self,
        _: &InputSelectLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    pub(super) fn select_right(
        &mut self,
        _: &InputSelectRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    pub(super) fn select_all(
        &mut self,
        _: &InputSelectAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = 0..self.value.len();
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn home(&mut self, _: &InputHome, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    pub(super) fn end(&mut self, _: &InputEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.value.len(), window, cx);
    }

    pub(super) fn backspace(
        &mut self,
        _: &InputBackspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    pub(super) fn delete(&mut self, _: &InputDelete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if next == self.cursor_offset() {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    pub(super) fn paste(&mut self, _: &InputPaste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let single_line = text.replace(['\r', '\n'], "");
            self.replace_text_in_range(None, &single_line, window, cx);
        }
    }

    pub(super) fn copy(&mut self, _: &InputCopy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.value[self.selected_range.clone()].to_string(),
            ));
        }
    }

    pub(super) fn cut(&mut self, _: &InputCut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.value[self.selected_range.clone()].to_string(),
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

    pub(super) fn open_context_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let has_sel = !self.selected_range.is_empty();
        let has_text = !self.value.is_empty();
        let can_copy = !self.masked && has_sel;
        let has_clip_text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|t| !t.is_empty());

        let this = cx.entity().clone();
        let this_copy = this.clone();
        let this_paste = this.clone();
        let this_select_all = this.clone();
        let this_clear = this.clone();
        let this_dismiss = this.clone();

        let entries = vec![
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-cut", "Cut", move |w, cx| {
                    this.update(cx, |s, cx| s.cut(&InputCut, w, cx));
                })
                .with_shortcut("Ctrl+X")
                .disabled(!can_copy),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-copy", "Copy", move |w, cx| {
                    this_copy.update(cx, |s, cx| s.copy(&InputCopy, w, cx));
                })
                .with_icon(StudioIcon::Copy)
                .with_shortcut("Ctrl+C")
                .disabled(!can_copy),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-paste", "Paste", move |w, cx| {
                    this_paste.update(cx, |s, cx| s.paste(&InputPaste, w, cx));
                })
                .with_shortcut("Ctrl+V")
                .disabled(!has_clip_text),
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-select-all", "Select All", move |w, cx| {
                    this_select_all.update(cx, |s, cx| s.select_all(&InputSelectAll, w, cx));
                })
                .with_shortcut("Ctrl+A")
                .disabled(!has_text),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-clear", "Clear", move |w, cx| {
                    this_clear.update(cx, |s, cx| {
                        s.value.clear();
                        s.selected_range = 0..0;
                        s.selection_reversed = false;
                        s.marked_range = None;
                        s.scroll_x = px(0.0);
                        w.notify_text_input_changed(&s.focus_handle);
                        s.notify_change(w, cx);
                        cx.notify();
                    });
                })
                .with_icon(StudioIcon::Trash)
                .disabled(!has_text),
            ),
        ];

        let return_focus = Some(self.focus_handle.clone());
        let menu = cx.new(|cx| {
            StudioContextMenu::open(
                self.theme,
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

impl Focusable for StudioTextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for StudioTextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        if self.masked {
            Some("•".repeat(self.value[range].chars().count()))
        } else {
            Some(self.value[range].to_string())
        }
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.value.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let single_line = new_text.replace(['\r', '\n'], "");
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len());
        self.value = format!(
            "{}{}{}",
            &self.value[..start],
            single_line,
            &self.value[end..]
        );
        let cursor = start + single_line.len();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.notify_change(window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let single_line = new_text.replace(['\r', '\n'], "");
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len());
        self.value = format!(
            "{}{}{}",
            &self.value[..start],
            single_line,
            &self.value[end..]
        );
        if !single_line.is_empty() {
            self.marked_range = Some(start..start + single_line.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(start);
        let inserted_len_utf16 = single_line.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + sel.start.min(inserted_len_utf16)
                        ..insertion_start_utf16 + sel.end.min(inserted_len_utf16)),
                )
            })
            .unwrap_or_else(|| start + single_line.len()..start + single_line.len());
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        self.notify_change(window, cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let start_pos = self.position_for_byte(range.start)?;
        let end_pos = self.position_for_byte(range.end)?;
        Some(
            Bounds::from_corners(
                start_pos,
                point(
                    end_pos.x.max(start_pos.x + px(2.0)),
                    end_pos.y + self.last_line_height,
                ),
            )
            .intersect(&bounds),
        )
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let idx = self.index_for_mouse_position(point);
        Some(self.offset_to_utf16(idx))
    }
}
