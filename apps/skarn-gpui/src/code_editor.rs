//! Native GPUI Multi-Tab Code Editor backed by `skarn_core::Buffer` (`ropey`).
//!
//! Features:
//! - Virtualized line viewport (`CommitMono`, right-aligned `tabular-nums` line gutter,
//!   active-line tint, theme-tuned syntax highlighting reusing `markdown.rs`)
//! - Full interactive editing via GPUI `EntityInputHandler` & keybindings:
//!   mouse click cursor placement, click-drag text selection, arrows / Home / End /
//!   PageUp / PageDown / Ctrl+Arrow, Shift selection, Enter auto-indent, Tab indent,
//!   Ctrl+Z / Ctrl+Y undo/redo, Ctrl+C / Ctrl+X / Ctrl+V / Ctrl+A, and Ctrl+S save
//! - Inline LSP diagnostic gutter markers and flattened Studio v3 bottom status strip
//!   (`E` / `W` counts in `CommitMono` `tnum`, `Ln X, Col Y`, language, encoding)

use std::collections::HashMap;
use std::ops::Range;

use gpui::{
    actions, div, fill, point, prelude::*, px, size, App, Bounds, ClipboardItem, Context,
    CursorStyle, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    Focusable, Font, FontStyle, FontWeight, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Render, ScrollEvent,
    ShapedLine, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
};
use skarn_core::{Buffer, Position};
use skarn_protocol::{BufferId, DiagnosticSeverity};

use crate::markdown::{syntax_color, tokenize_code_line, SyntaxKind};
use crate::runtime_bridge::RuntimeBridge;
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, SPACE_1, SPACE_3, SPACE_HALF, TYPE_BADGE,
    TYPE_META,
};
use crate::ui::{
    context_menu::reveal_in_file_explorer, icon, ContextMenuEntry, ContextMenuItem,
    StudioContextMenu, StudioIcon, ICON_SM,
};

const EDITOR_FONT_SIZE_PX: f32 = 13.0;
const EDITOR_LINE_HEIGHT_PX: f32 = 20.0;
const EDITOR_GUTTER_WIDTH_PX: f32 = 58.0;
const EDITOR_PAD_LEFT_PX: f32 = 10.0;
const EDITOR_PAD_TOP_PX: f32 = 8.0;
const MAX_UNDO_HISTORY: usize = 200;

actions!(
    code_editor,
    [
        EditorBackspace,
        EditorDelete,
        EditorEnter,
        EditorTab,
        EditorLeft,
        EditorRight,
        EditorUp,
        EditorDown,
        EditorWordLeft,
        EditorWordRight,
        EditorHome,
        EditorEnd,
        EditorPageUp,
        EditorPageDown,
        EditorSelectLeft,
        EditorSelectRight,
        EditorSelectUp,
        EditorSelectDown,
        EditorSelectHome,
        EditorSelectEnd,
        EditorSelectAll,
        EditorCopy,
        EditorCut,
        EditorPaste,
        EditorUndo,
        EditorRedo,
        EditorSave,
    ]
);

pub fn register_editor_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", EditorBackspace, Some("CodeEditor")),
        KeyBinding::new("delete", EditorDelete, Some("CodeEditor")),
        KeyBinding::new("enter", EditorEnter, Some("CodeEditor")),
        KeyBinding::new("tab", EditorTab, Some("CodeEditor")),
        KeyBinding::new("left", EditorLeft, Some("CodeEditor")),
        KeyBinding::new("right", EditorRight, Some("CodeEditor")),
        KeyBinding::new("up", EditorUp, Some("CodeEditor")),
        KeyBinding::new("down", EditorDown, Some("CodeEditor")),
        KeyBinding::new("ctrl-left", EditorWordLeft, Some("CodeEditor")),
        KeyBinding::new("ctrl-right", EditorWordRight, Some("CodeEditor")),
        KeyBinding::new("home", EditorHome, Some("CodeEditor")),
        KeyBinding::new("end", EditorEnd, Some("CodeEditor")),
        KeyBinding::new("pageup", EditorPageUp, Some("CodeEditor")),
        KeyBinding::new("pagedown", EditorPageDown, Some("CodeEditor")),
        KeyBinding::new("shift-left", EditorSelectLeft, Some("CodeEditor")),
        KeyBinding::new("shift-right", EditorSelectRight, Some("CodeEditor")),
        KeyBinding::new("shift-up", EditorSelectUp, Some("CodeEditor")),
        KeyBinding::new("shift-down", EditorSelectDown, Some("CodeEditor")),
        KeyBinding::new("shift-home", EditorSelectHome, Some("CodeEditor")),
        KeyBinding::new("shift-end", EditorSelectEnd, Some("CodeEditor")),
        KeyBinding::new("ctrl-a", EditorSelectAll, Some("CodeEditor")),
        KeyBinding::new("ctrl-c", EditorCopy, Some("CodeEditor")),
        KeyBinding::new("ctrl-x", EditorCut, Some("CodeEditor")),
        KeyBinding::new("ctrl-v", EditorPaste, Some("CodeEditor")),
        KeyBinding::new("ctrl-z", EditorUndo, Some("CodeEditor")),
        KeyBinding::new("ctrl-y", EditorRedo, Some("CodeEditor")),
        KeyBinding::new("ctrl-shift-z", EditorRedo, Some("CodeEditor")),
        KeyBinding::new("ctrl-s", EditorSave, Some("CodeEditor")),
    ]);
}

#[derive(Clone)]
struct UndoEntry {
    text: String,
    cursor: Position,
}

/// Per-tab editor document state backed by `skarn_core::Buffer` (`ropey`).
pub struct EditorTabDoc {
    pub buffer_id: BufferId,
    pub path: String,
    pub language: String,
    pub buffer: Buffer,
    pub saved_text: String,
    pub cursor: Position,
    pub anchor: Position,
    pub scroll_top_line: usize,
    pub marked_range: Option<Range<usize>>,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    last_synced_version: u64,
}

impl EditorTabDoc {
    pub fn from_snapshot(snap: &skarn_protocol::BufferSnapshotDto) -> Self {
        let buffer = Buffer::from_text(&snap.text);
        let saved_text = if snap.dirty {
            String::new()
        } else {
            snap.text.clone()
        };
        Self {
            buffer_id: snap.buffer_id.clone(),
            path: snap.path.as_str().replace('\\', "/"),
            language: snap.language.clone(),
            buffer,
            saved_text,
            cursor: Position::start(),
            anchor: Position::start(),
            scroll_top_line: 0,
            marked_range: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_synced_version: snap.version,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.buffer.text() != self.saved_text
    }

    pub fn selection_ordered(&self) -> (Position, Position) {
        (self.anchor.min(self.cursor), self.anchor.max(self.cursor))
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    pub fn selected_text(&self) -> String {
        if !self.has_selection() {
            return String::new();
        }
        let (a, b) = self.selection_ordered();
        let start = self.buffer.position_to_char(a);
        let end = self.buffer.position_to_char(b);
        let full = self.buffer.text();
        full.chars()
            .skip(start)
            .take(end.saturating_sub(start))
            .collect()
    }

    fn push_undo(&mut self) {
        let entry = UndoEntry {
            text: self.buffer.text(),
            cursor: self.cursor,
        };
        if self.undo_stack.last().is_some_and(|e| e.text == entry.text) {
            return;
        }
        self.undo_stack.push(entry);
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn replace_selection(&mut self, text: &str) {
        self.push_undo();
        let (a, b) = self.selection_ordered();
        if a != b {
            self.buffer.remove(a, b);
        }
        self.buffer.insert(a, text);
        let new_char = self.buffer.position_to_char(a) + text.chars().count();
        let next_pos = self.buffer.char_to_position(new_char);
        self.cursor = next_pos;
        self.anchor = next_pos;
    }

    pub fn delete_backward(&mut self) {
        if self.has_selection() {
            self.replace_selection("");
            return;
        }
        let cur = self.buffer.position_to_char(self.cursor);
        if cur == 0 {
            return;
        }
        self.push_undo();
        let prev_pos = self.buffer.char_to_position(cur - 1);
        self.buffer.remove(prev_pos, self.cursor);
        self.cursor = prev_pos;
        self.anchor = prev_pos;
    }

    pub fn delete_forward(&mut self) {
        if self.has_selection() {
            self.replace_selection("");
            return;
        }
        let cur = self.buffer.position_to_char(self.cursor);
        if cur >= self.buffer.len_chars() {
            return;
        }
        self.push_undo();
        let next_pos = self.buffer.char_to_position(cur + 1);
        self.buffer.remove(self.cursor, next_pos);
        self.anchor = self.cursor;
    }

    pub fn insert_newline_auto_indent(&mut self) {
        let line_text = self.buffer.line(self.cursor.line).unwrap_or_default();
        let indent: String = line_text
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let mut insert = String::with_capacity(1 + indent.len());
        insert.push('\n');
        insert.push_str(&indent);
        self.replace_selection(&insert);
    }

    pub fn indent_unit(&self) -> &'static str {
        match self.language.to_ascii_lowercase().as_str() {
            "rust" | "rs" | "python" | "py" => "    ",
            _ => "  ",
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(UndoEntry {
            text: self.buffer.text(),
            cursor: self.cursor,
        });
        self.buffer = Buffer::from_text(&prev.text);
        self.cursor = self
            .buffer
            .char_to_position(self.buffer.position_to_char(prev.cursor));
        self.anchor = self.cursor;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(UndoEntry {
            text: self.buffer.text(),
            cursor: self.cursor,
        });
        self.buffer = Buffer::from_text(&next.text);
        self.cursor = self
            .buffer
            .char_to_position(self.buffer.position_to_char(next.cursor));
        self.anchor = self.cursor;
        true
    }

    pub fn ensure_cursor_visible(&mut self, visible_lines: usize) {
        let vis = visible_lines.max(1);
        if self.cursor.line < self.scroll_top_line {
            self.scroll_top_line = self.cursor.line;
        } else if self.cursor.line >= self.scroll_top_line + vis {
            self.scroll_top_line = self.cursor.line + 1 - vis;
        }
        let max_top = self.buffer.line_count().saturating_sub(1);
        self.scroll_top_line = self.scroll_top_line.min(max_top);
    }

    pub fn move_left(&mut self, select: bool) {
        let cur = self.buffer.position_to_char(self.cursor);
        let next = self.buffer.char_to_position(cur.saturating_sub(1));
        self.cursor = next;
        if !select {
            self.anchor = next;
        }
    }

    pub fn move_right(&mut self, select: bool) {
        let cur = self.buffer.position_to_char(self.cursor);
        let max = self.buffer.len_chars();
        let next = self.buffer.char_to_position((cur + 1).min(max));
        self.cursor = next;
        if !select {
            self.anchor = next;
        }
    }

    pub fn move_word_left(&mut self) {
        let text = self.buffer.text();
        let chars: Vec<char> = text.chars().collect();
        let mut idx = self.buffer.position_to_char(self.cursor);
        while idx > 0 && chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        while idx > 0 && (chars[idx - 1].is_alphanumeric() || chars[idx - 1] == '_') {
            idx -= 1;
        }
        if idx == self.buffer.position_to_char(self.cursor) && idx > 0 {
            idx -= 1;
        }
        self.cursor = self.buffer.char_to_position(idx);
        self.anchor = self.cursor;
    }

    pub fn move_word_right(&mut self) {
        let text = self.buffer.text();
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut idx = self.buffer.position_to_char(self.cursor);
        while idx < len && (chars[idx].is_alphanumeric() || chars[idx] == '_') {
            idx += 1;
        }
        while idx < len && chars[idx].is_whitespace() {
            idx += 1;
        }
        if idx == self.buffer.position_to_char(self.cursor) && idx < len {
            idx += 1;
        }
        self.cursor = self.buffer.char_to_position(idx);
        self.anchor = self.cursor;
    }

    pub fn move_vertical(&mut self, delta: isize, select: bool) {
        let line_count = self.buffer.line_count().max(1);
        let target_line = if delta < 0 {
            self.cursor.line.saturating_sub(delta.unsigned_abs())
        } else {
            (self.cursor.line + delta as usize).min(line_count - 1)
        };
        let col = self.cursor.col.min(self.buffer.line_len(target_line));
        self.cursor = Position::new(target_line, col);
        if !select {
            self.anchor = self.cursor;
        }
    }

    pub fn move_home(&mut self, select: bool) {
        self.cursor = Position::new(self.cursor.line, 0);
        if !select {
            self.anchor = self.cursor;
        }
    }

    pub fn move_end(&mut self, select: bool) {
        let len = self.buffer.line_len(self.cursor.line);
        self.cursor = Position::new(self.cursor.line, len);
        if !select {
            self.anchor = self.cursor;
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = Position::start();
        self.cursor = self.buffer.char_to_position(self.buffer.len_chars());
    }

    fn utf16_to_char_idx(&self, utf16_offset: usize) -> usize {
        let text = self.buffer.text();
        let mut units = 0usize;
        for (char_idx, ch) in text.chars().enumerate() {
            if units >= utf16_offset {
                return char_idx;
            }
            units += ch.len_utf16();
        }
        self.buffer.len_chars()
    }

    fn char_idx_to_utf16(&self, char_idx: usize) -> usize {
        let text = self.buffer.text();
        text.chars().take(char_idx).map(char::len_utf16).sum()
    }
}

/// Shared shaped-line layout cache stored on `CodeEditorView` during `paint`.
#[derive(Default)]
struct PaintLayoutCache {
    bounds: Option<Bounds<Pixels>>,
    visible_lines: usize,
    scroll_top_line: usize,
    line_height: Pixels,
    shaped_lines: Vec<(usize, ShapedLine)>,
}

/// Multi-tab native code editor GPUI view.
pub struct CodeEditorView {
    bridge: Entity<RuntimeBridge>,
    docs: HashMap<BufferId, EditorTabDoc>,
    active_doc_id: Option<BufferId>,
    focus_handle: FocusHandle,
    is_selecting: bool,
    context_menu: Option<Entity<StudioContextMenu>>,
    layout_cache: PaintLayoutCache,
    last_observer_key: u64,
}

impl CodeEditorView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let initial_key = bridge.read(cx).code_editor_observer_key();
        cx.observe(&bridge, |this, b, cx| {
            let key = b.read(cx).code_editor_observer_key();
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            this.sync_from_bridge(b.read(cx));
            cx.notify();
        })
        .detach();

        let mut view = Self {
            bridge,
            docs: HashMap::new(),
            active_doc_id: None,
            focus_handle: cx.focus_handle(),
            is_selecting: false,
            context_menu: None,
            layout_cache: PaintLayoutCache::default(),
            last_observer_key: initial_key,
        };
        let bridge_ref = view.bridge.clone();
        view.sync_from_bridge(bridge_ref.read(cx));
        view
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    pub fn active_doc(&self) -> Option<&EditorTabDoc> {
        let id = self.active_doc_id.as_ref()?;
        self.docs.get(id)
    }

    pub fn active_doc_mut(&mut self) -> Option<&mut EditorTabDoc> {
        let id = self.active_doc_id.clone()?;
        self.docs.get_mut(&id)
    }

    fn sync_from_bridge(&mut self, b: &RuntimeBridge) {
        let open_ids: std::collections::HashSet<&BufferId> =
            b.open_buffers.iter().map(|buf| &buf.buffer_id).collect();
        self.docs.retain(|id, _| open_ids.contains(id));

        for snap in &b.open_buffers {
            if let Some(doc) = self.docs.get_mut(&snap.buffer_id) {
                if !snap.dirty && doc.last_synced_version != snap.version {
                    // External reload or save cleared dirty state on runtime.
                    doc.saved_text = doc.buffer.text();
                    doc.last_synced_version = snap.version;
                } else if !snap.dirty
                    && ((doc.saved_text != doc.buffer.text() && !doc.is_dirty())
                        || snap.text == doc.buffer.text())
                {
                    doc.saved_text = snap.text.clone();
                    doc.last_synced_version = snap.version;
                }
            } else {
                self.docs
                    .insert(snap.buffer_id.clone(), EditorTabDoc::from_snapshot(snap));
            }
        }
        self.active_doc_id = b.active_buffer_id.clone();
    }

    fn push_active_text_to_runtime(&mut self, cx: &mut Context<Self>) {
        let Some((id, new_text)) = self
            .active_doc()
            .map(|d| (d.buffer_id.clone(), d.buffer.text()))
        else {
            return;
        };
        let _ = self
            .bridge
            .update(cx, |b, cx| b.apply_buffer_text(&id, &new_text, cx));
        if let Some(buf) = self.bridge.read(cx).buffer_by_id(&id) {
            let v = buf.version;
            if let Some(doc) = self.docs.get_mut(&id) {
                doc.last_synced_version = v;
            }
        }
    }

    fn position_for_mouse(&self, pos: Point<Pixels>) -> Position {
        let Some(bounds) = self.layout_cache.bounds else {
            return Position::start();
        };
        let Some(doc) = self.active_doc() else {
            return Position::start();
        };
        let lh = f32::from(self.layout_cache.line_height).max(EDITOR_LINE_HEIGHT_PX);
        let rel_y = (f32::from(pos.y - bounds.top()) - EDITOR_PAD_TOP_PX).max(0.0);
        let row_offset = (rel_y / lh) as usize;
        let line_idx = (self.layout_cache.scroll_top_line + row_offset)
            .min(doc.buffer.line_count().saturating_sub(1));

        let rel_x = px((f32::from(pos.x - bounds.left())
            - EDITOR_GUTTER_WIDTH_PX
            - EDITOR_PAD_LEFT_PX)
            .max(0.0));
        let col = if let Some((_, shaped)) = self
            .layout_cache
            .shaped_lines
            .iter()
            .find(|(idx, _)| *idx == line_idx)
        {
            let byte_idx = shaped.closest_index_for_x(rel_x);
            let line_str = doc.buffer.line(line_idx).unwrap_or_default();
            line_str[..byte_idx.min(line_str.len())].chars().count()
        } else {
            let line_str = doc.buffer.line(line_idx).unwrap_or_default();
            let approx_char_w = EDITOR_FONT_SIZE_PX * 0.6;
            ((f32::from(rel_x) / approx_char_w).round() as usize).min(line_str.chars().count())
        };
        Position::new(line_idx, col)
    }

    fn on_mouse_down(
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

    fn on_mouse_move(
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

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn open_context_menu(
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

    fn on_scroll_wheel(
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
    fn on_backspace(&mut self, _: &EditorBackspace, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.delete_backward();
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    fn on_delete(&mut self, _: &EditorDelete, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.delete_forward();
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    fn on_enter(&mut self, _: &EditorEnter, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.insert_newline_auto_indent();
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    fn on_tab(&mut self, _: &EditorTab, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            let unit = doc.indent_unit();
            doc.replace_selection(unit);
            doc.ensure_cursor_visible(vis);
        }
        self.push_active_text_to_runtime(cx);
        cx.notify();
    }

    fn on_left(&mut self, _: &EditorLeft, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_left(false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    fn on_right(&mut self, _: &EditorRight, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_right(false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    fn on_up(&mut self, _: &EditorUp, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(-1, false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    fn on_down(&mut self, _: &EditorDown, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(1, false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    fn on_word_left(&mut self, _: &EditorWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_word_left();
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    fn on_word_right(&mut self, _: &EditorWordRight, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_word_right();
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    fn on_home(&mut self, _: &EditorHome, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_home(false);
        }
        cx.notify();
    }

    fn on_end(&mut self, _: &EditorEnd, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_end(false);
        }
        cx.notify();
    }

    fn on_page_up(&mut self, _: &EditorPageUp, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(-(vis as isize), false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    fn on_page_down(&mut self, _: &EditorPageDown, _: &mut Window, cx: &mut Context<Self>) {
        let vis = self.layout_cache.visible_lines.max(10);
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(vis as isize, false);
            doc.ensure_cursor_visible(vis);
        }
        cx.notify();
    }

    fn on_select_left(&mut self, _: &EditorSelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_left(true);
        }
        cx.notify();
    }

    fn on_select_right(&mut self, _: &EditorSelectRight, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_right(true);
        }
        cx.notify();
    }

    fn on_select_up(&mut self, _: &EditorSelectUp, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(-1, true);
        }
        cx.notify();
    }

    fn on_select_down(&mut self, _: &EditorSelectDown, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_vertical(1, true);
        }
        cx.notify();
    }

    fn on_select_home(&mut self, _: &EditorSelectHome, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_home(true);
        }
        cx.notify();
    }

    fn on_select_end(&mut self, _: &EditorSelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.move_end(true);
        }
        cx.notify();
    }

    fn on_select_all(&mut self, _: &EditorSelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc_mut() {
            doc.select_all();
        }
        cx.notify();
    }

    fn on_copy(&mut self, _: &EditorCopy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.active_doc().map(EditorTabDoc::selected_text) {
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn on_cut(&mut self, _: &EditorCut, _: &mut Window, cx: &mut Context<Self>) {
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

    fn on_paste(&mut self, _: &EditorPaste, _: &mut Window, cx: &mut Context<Self>) {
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

    fn on_undo(&mut self, _: &EditorUndo, _: &mut Window, cx: &mut Context<Self>) {
        let changed = self.active_doc_mut().is_some_and(EditorTabDoc::undo);
        if changed {
            self.push_active_text_to_runtime(cx);
            cx.notify();
        }
    }

    fn on_redo(&mut self, _: &EditorRedo, _: &mut Window, cx: &mut Context<Self>) {
        let changed = self.active_doc_mut().is_some_and(EditorTabDoc::redo);
        if changed {
            self.push_active_text_to_runtime(cx);
            cx.notify();
        }
    }

    fn on_save(&mut self, _: &EditorSave, _: &mut Window, cx: &mut Context<Self>) {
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

impl Focusable for CodeEditorView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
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

struct EditorViewportElement {
    editor: Entity<CodeEditorView>,
}

struct EditorPrepaint {
    line_height: Pixels,
    visible_lines: usize,
    scroll_top_line: usize,
    active_row_quad: Option<PaintQuad>,
    gutter_divider: PaintQuad,
    gutter_bg: PaintQuad,
    diag_markers: Vec<PaintQuad>,
    selection_quads: Vec<PaintQuad>,
    cursor_quad: Option<PaintQuad>,
    gutter_lines: Vec<(usize, ShapedLine)>,
    code_lines: Vec<(usize, ShapedLine)>,
}

impl Element for EditorViewportElement {
    type RequestLayoutState = ();
    type PrepaintState = EditorPrepaint;

    fn id(&self) -> Option<ElementId> {
        Some("code-editor-viewport-el".into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = gpui::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let line_height = px(EDITOR_LINE_HEIGHT_PX);
        let font_size = px(EDITOR_FONT_SIZE_PX);
        let viewport_h =
            (f32::from(bounds.size.height) - EDITOR_PAD_TOP_PX).max(EDITOR_LINE_HEIGHT_PX);
        let visible_lines = ((viewport_h / EDITOR_LINE_HEIGHT_PX).ceil() as usize).max(1);

        let (theme, is_focused, snapshot) = {
            let view = self.editor.read(cx);
            let t = view.bridge.read(cx).theme();
            let is_focused = view.focus_handle.is_focused(window);
            let snap = view.active_doc().map(|d| {
                let diag_map: HashMap<usize, DiagnosticSeverity> = view
                    .bridge
                    .read(cx)
                    .diagnostics_for_path(&d.path)
                    .into_iter()
                    .fold(HashMap::new(), |mut acc, diag| {
                        let line = diag.line as usize;
                        let entry = acc.entry(line).or_insert(diag.severity);
                        if diag.severity == DiagnosticSeverity::Error {
                            *entry = DiagnosticSeverity::Error;
                        }
                        acc
                    });
                let total_lines = d.buffer.line_count().max(1);
                let top = d.scroll_top_line.min(total_lines.saturating_sub(1));
                let end = (top + visible_lines).min(total_lines);
                let lines: Vec<(usize, String)> = (top..end)
                    .map(|idx| (idx, d.buffer.line(idx).unwrap_or_default()))
                    .collect();
                (
                    d.language.clone(),
                    d.cursor,
                    d.selection_ordered(),
                    d.has_selection(),
                    top,
                    lines,
                    diag_map,
                )
            });
            (t, is_focused, snap)
        };

        let gutter_bg = fill(
            Bounds::new(
                bounds.origin,
                size(px(EDITOR_GUTTER_WIDTH_PX), bounds.size.height),
            ),
            theme.ground,
        );
        let gutter_divider = fill(
            Bounds::new(
                point(bounds.left() + px(EDITOR_GUTTER_WIDTH_PX), bounds.top()),
                size(px(1.0), bounds.size.height),
            ),
            theme.grid_minor,
        );

        let mut active_row_quad = None;
        let mut diag_markers = Vec::new();
        let mut selection_quads = Vec::new();
        let mut cursor_quad = None;
        let mut gutter_lines = Vec::new();
        let mut code_lines = Vec::new();
        let mut scroll_top_line = 0usize;

        if let Some((lang, cursor, (sel_a, sel_b), has_sel, top, lines, diag_map)) = snapshot {
            scroll_top_line = top;
            let text_sys = window.text_system();

            for (row_idx, (line_idx, line_text)) in lines.into_iter().enumerate() {
                let y =
                    bounds.top() + px(EDITOR_PAD_TOP_PX + (row_idx as f32) * EDITOR_LINE_HEIGHT_PX);
                let is_active = line_idx == cursor.line;

                if is_active {
                    active_row_quad = Some(fill(
                        Bounds::new(
                            point(bounds.left() + px(EDITOR_GUTTER_WIDTH_PX + 1.0), y),
                            size(
                                (bounds.size.width - px(EDITOR_GUTTER_WIDTH_PX + 1.0)).max(px(0.0)),
                                line_height,
                            ),
                        ),
                        theme.editor_active_line,
                    ));
                }

                // Inline LSP diagnostic gutter marker (2px mineral bar)
                if let Some(&sev) = diag_map.get(&line_idx) {
                    let color = match sev {
                        DiagnosticSeverity::Error => theme.err,
                        DiagnosticSeverity::Warning => theme.warn,
                        _ => theme.info,
                    };
                    diag_markers.push(fill(
                        Bounds::new(
                            point(bounds.left() + px(2.0), y + px(2.0)),
                            size(px(2.5), line_height - px(4.0)),
                        ),
                        color,
                    ));
                }

                // Right-aligned CommitMono line number gutter
                let num_str = format!("{:>5}", line_idx + 1);
                let num_run = TextRun {
                    len: num_str.len(),
                    font: Font {
                        family: FONT_MONO.into(),
                        features: tabular_nums(),
                        weight: if is_active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        },
                        ..Default::default()
                    },
                    color: if is_active {
                        theme.editor_gutter_active.into()
                    } else {
                        theme.editor_gutter_ink.into()
                    },
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped_num = text_sys.shape_line(num_str.into(), px(11.5), &[num_run], None);
                gutter_lines.push((line_idx, shaped_num));

                // Syntax-highlighted code line reusing `markdown.rs` tokenizer
                let runs = build_syntax_runs(&lang, &line_text, theme);
                let shaped_code =
                    text_sys.shape_line(line_text.clone().into(), font_size, &runs, None);

                let code_x = bounds.left() + px(EDITOR_GUTTER_WIDTH_PX + EDITOR_PAD_LEFT_PX);

                // Selection highlight on this line
                if has_sel && line_idx >= sel_a.line && line_idx <= sel_b.line {
                    let line_chars = line_text.chars().count();
                    let start_col = if line_idx == sel_a.line {
                        sel_a.col.min(line_chars)
                    } else {
                        0
                    };
                    let end_col = if line_idx == sel_b.line {
                        sel_b.col.min(line_chars)
                    } else {
                        line_chars
                    };
                    let sb = char_to_byte(&line_text, start_col);
                    let eb = char_to_byte(&line_text, end_col);
                    let sx = code_x + shaped_code.x_for_index(sb);
                    let ex = if line_idx < sel_b.line {
                        (code_x + shaped_code.x_for_index(eb) + px(6.0)).max(sx + px(6.0))
                    } else {
                        code_x + shaped_code.x_for_index(eb)
                    };
                    if ex > sx {
                        selection_quads.push(fill(
                            Bounds::from_corners(point(sx, y), point(ex, y + line_height)),
                            theme.editor_selection,
                        ));
                    }
                }

                // Caret quad on active line when focused
                if is_active && is_focused {
                    let cb = char_to_byte(&line_text, cursor.col);
                    let cx_pos = code_x + shaped_code.x_for_index(cb);
                    cursor_quad = Some(fill(
                        Bounds::new(
                            point(cx_pos, y + px(1.5)),
                            size(px(1.5), line_height - px(3.0)),
                        ),
                        theme.pyrite,
                    ));
                }

                code_lines.push((line_idx, shaped_code));
            }
        }

        EditorPrepaint {
            line_height,
            visible_lines,
            scroll_top_line,
            active_row_quad,
            gutter_divider,
            gutter_bg,
            diag_markers,
            selection_quads,
            cursor_quad,
            gutter_lines,
            code_lines,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.editor.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        window.paint_quad(prepaint.gutter_bg.clone());
        if let Some(active) = prepaint.active_row_quad.take() {
            window.paint_quad(active);
        }
        window.paint_quad(prepaint.gutter_divider.clone());
        for marker in prepaint.diag_markers.drain(..) {
            window.paint_quad(marker);
        }
        for sel in prepaint.selection_quads.drain(..) {
            window.paint_quad(sel);
        }

        let lh = prepaint.line_height;
        for (row_idx, (_, num)) in prepaint.gutter_lines.iter().enumerate() {
            let y = bounds.top() + px(EDITOR_PAD_TOP_PX + (row_idx as f32) * EDITOR_LINE_HEIGHT_PX);
            let _ = num.paint(
                point(bounds.left() + px(8.0), y + px(1.0)),
                lh,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        for (row_idx, (_, line)) in prepaint.code_lines.iter().enumerate() {
            let y = bounds.top() + px(EDITOR_PAD_TOP_PX + (row_idx as f32) * EDITOR_LINE_HEIGHT_PX);
            let _ = line.paint(
                point(
                    bounds.left() + px(EDITOR_GUTTER_WIDTH_PX + EDITOR_PAD_LEFT_PX),
                    y,
                ),
                lh,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        if let Some(cur) = prepaint.cursor_quad.take() {
            window.paint_quad(cur);
        }

        let shaped_lines = std::mem::take(&mut prepaint.code_lines);
        let vis = prepaint.visible_lines;
        let top = prepaint.scroll_top_line;
        self.editor.update(cx, |view, _| {
            view.layout_cache = PaintLayoutCache {
                bounds: Some(bounds),
                visible_lines: vis,
                scroll_top_line: top,
                line_height: lh,
                shaped_lines,
            };
        });
    }
}

fn char_to_byte(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(b, _)| b)
}

fn build_syntax_runs(lang: &str, line: &str, theme: StudioTheme) -> Vec<TextRun> {
    if line.is_empty() {
        return Vec::new();
    }
    let mut runs = Vec::new();
    for (range, kind) in tokenize_code_line(Some(lang), line) {
        let len = range.end.saturating_sub(range.start);
        if len == 0 {
            continue;
        }
        runs.push(TextRun {
            len,
            font: Font {
                family: FONT_MONO.into(),
                weight: if kind == SyntaxKind::Keyword {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                },
                style: if kind == SyntaxKind::Comment {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            },
            color: syntax_color(kind, theme).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    runs
}

impl Render for CodeEditorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, path, lang, is_dirty, cursor, errs, warns) = {
            let b = self.bridge.read(cx);
            let t = b.theme();
            if let Some(doc) = self.active_doc() {
                let (e, w) = b.diagnostic_counts(Some(&doc.path));
                (
                    t,
                    Some(doc.path.clone()),
                    Some(doc.language.clone()),
                    doc.is_dirty(),
                    doc.cursor,
                    e,
                    w,
                )
            } else {
                (t, None, None, false, Position::start(), 0, 0)
            }
        };
        let has_doc = path.is_some();

        let _ = UnderlineStyle::default();

        div()
            .id("code-editor-root")
            .key_context("CodeEditor")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_backspace))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_enter))
            .on_action(cx.listener(Self::on_tab))
            .on_action(cx.listener(Self::on_left))
            .on_action(cx.listener(Self::on_right))
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_word_left))
            .on_action(cx.listener(Self::on_word_right))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_action(cx.listener(Self::on_page_up))
            .on_action(cx.listener(Self::on_page_down))
            .on_action(cx.listener(Self::on_select_left))
            .on_action(cx.listener(Self::on_select_right))
            .on_action(cx.listener(Self::on_select_up))
            .on_action(cx.listener(Self::on_select_down))
            .on_action(cx.listener(Self::on_select_home))
            .on_action(cx.listener(Self::on_select_end))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_undo))
            .on_action(cx.listener(Self::on_redo))
            .on_action(cx.listener(Self::on_save))
            .size_full()
            .bg(t.well)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .id("code-editor-viewport")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .cursor(CursorStyle::IBeam)
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::open_context_menu))
                    .on_mouse_move(cx.listener(Self::on_mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
                    .on_scroll(cx.listener(Self::on_scroll_wheel))
                    .child(EditorViewportElement {
                        editor: cx.entity().clone(),
                    }),
            )
            // Flattened Studio v3 status strip (truthful: hides bogus coords/encoding when no buffer is open)
            .child(
                div()
                    .id("code-editor-status-bar")
                    .h(px(24.0))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .px(px(SPACE_3))
                    .bg(t.surface)
                    .border_t_1()
                    .border_color(t.grid_major)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_3))
                    .font_family(FONT_MONO)
                    .font_features(tabular_nums())
                    .text_size(px(TYPE_META))
                    .text_color(t.ink_secondary)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_3))
                            .min_w_0()
                            .flex_1()
                            .when(has_doc, |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .text_color(if errs > 0 { t.err } else { t.ink_muted })
                                        .child(icon(
                                            StudioIcon::Error,
                                            ICON_SM,
                                            if errs > 0 { t.err } else { t.ink_muted },
                                        ))
                                        .child(format!("E {errs}")),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .text_color(if warns > 0 { t.warn } else { t.ink_muted })
                                        .child(icon(
                                            StudioIcon::Warning,
                                            ICON_SM,
                                            if warns > 0 { t.warn } else { t.ink_muted },
                                        ))
                                        .child(format!("W {warns}")),
                                )
                            })
                            .when_some(path, |row, p| {
                                row.child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .max_w(px(300.0))
                                        .truncate()
                                        .text_color(t.ink_muted)
                                        .child(p),
                                )
                            }),
                    )
                    .when(has_doc, |bar| {
                        bar.child(
                            div()
                                .id("code-editor-status-meta")
                                .debug_selector(|| "code-editor-status-meta".to_string())
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_3))
                                .when(is_dirty, |row| {
                                    row.child(
                                        div()
                                            .px(px(SPACE_1))
                                            .py(px(SPACE_HALF))
                                            .rounded(px(RADIUS_1))
                                            .bg(t.tint_warn)
                                            .text_color(t.warn)
                                            .text_size(px(TYPE_BADGE))
                                            .child("modified"),
                                    )
                                })
                                .child(format!("Ln {}, Col {}", cursor.line + 1, cursor.col + 1))
                                .when_some(lang, |row, l| row.child(l)),
                        )
                    }),
            )
            .when_some(self.context_menu.clone(), |el, menu| el.child(menu))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_edit_undo_redo_and_auto_indent_work_cleanly() {
        let snap = skarn_protocol::BufferSnapshotDto {
            buffer_id: BufferId::new("b1").expect("id"),
            path: skarn_protocol::WorkspacePath::new("src/lib.rs").expect("path"),
            language: "rust".into(),
            text: "fn main() {\n    let x = 1;\n}".into(),
            version: 1,
            dirty: false,
            selection: None,
        };
        let mut doc = EditorTabDoc::from_snapshot(&snap);
        assert!(!doc.is_dirty());

        doc.cursor = Position::new(1, 14);
        doc.anchor = doc.cursor;
        doc.insert_newline_auto_indent();
        assert_eq!(doc.buffer.line(2).as_deref(), Some("    "));
        assert!(doc.is_dirty());

        doc.replace_selection("let y = 2;");
        assert!(doc.buffer.text().contains("    let y = 2;"));

        assert!(doc.undo());
        assert!(!doc.buffer.text().contains("let y = 2;"));
        assert!(doc.redo());
        assert!(doc.buffer.text().contains("let y = 2;"));

        doc.saved_text = doc.buffer.text();
        assert!(!doc.is_dirty());
    }

    #[gpui::test]
    async fn code_editor_empty_buffer_hides_status_coords_and_encoding(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(480.0), px(240.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_editor_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        cx.new(|cx| CodeEditorView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open code editor window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        assert!(
            vcx.debug_bounds("code-editor-status-meta").is_none(),
            "empty editor must hide Ln/Col, language, and UTF-8 metadata"
        );
        let prod = include_str!("code_editor.rs")
            .split("mod tests {")
            .next()
            .unwrap_or("");
        assert!(
            !prod.contains("\"UTF-8\""),
            "code_editor must not hardcode UTF-8 when encoding is unknown"
        );
    }
}
