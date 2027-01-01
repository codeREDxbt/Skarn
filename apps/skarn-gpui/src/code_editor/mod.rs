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

mod doc;
mod input;
mod viewport;

#[cfg(test)]
mod tests;

pub use doc::EditorTabDoc;

use std::collections::HashMap;

use gpui::{
    actions, div, prelude::*, px, App, Context, CursorStyle, Entity, FocusHandle, Focusable,
    KeyBinding, MouseButton, Pixels, Point, Render, UnderlineStyle, Window,
};
use skarn_core::Position;
use skarn_protocol::BufferId;

use crate::runtime_bridge::RuntimeBridge;
use crate::theme::{
    tabular_nums, FONT_MONO, RADIUS_1, SPACE_1, SPACE_3, SPACE_HALF, TYPE_BADGE, TYPE_META,
};
use crate::ui::{icon, StudioContextMenu, StudioIcon, ICON_SM};

use viewport::{EditorViewportElement, PaintLayoutCache};

pub(super) const EDITOR_FONT_SIZE_PX: f32 = 13.0;
pub(super) const EDITOR_LINE_HEIGHT_PX: f32 = 20.0;
pub(super) const EDITOR_GUTTER_WIDTH_PX: f32 = 58.0;
pub(super) const EDITOR_PAD_LEFT_PX: f32 = 10.0;
pub(super) const EDITOR_PAD_TOP_PX: f32 = 8.0;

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

/// Multi-tab native code editor GPUI view.
pub struct CodeEditorView {
    pub(super) bridge: Entity<RuntimeBridge>,
    pub(super) docs: HashMap<BufferId, EditorTabDoc>,
    pub(super) active_doc_id: Option<BufferId>,
    pub(super) focus_handle: FocusHandle,
    pub(super) is_selecting: bool,
    pub(super) context_menu: Option<Entity<StudioContextMenu>>,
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

    pub(super) fn push_active_text_to_runtime(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn position_for_mouse(&self, pos: Point<Pixels>) -> Position {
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
}

impl Focusable for CodeEditorView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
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
