//! Native GPU Integrated Terminal (`vt100` 0.18 + `skarn_runtime::terminal`).
//!
//! Renders an ANSI/VT cell grid directly in GPUI using `CommitMono` and the
//! active Studio v3 mineral ANSI palette (`t.ansi_palette()`).
//! Features:
//! - Multiple terminal tabs (`+ New Terminal`, close tab, title/exit-code indicator)
//! - Auto-resizing PTY (`cols × rows`) computed cleanly from viewport pixel bounds
//! - Scrollback viewport (wheel scrolling)
//! - Full keyboard forwarding (`Ctrl+C` interrupt vs `Ctrl+Shift+C` copy,
//!   `Ctrl+Shift+V` paste, arrows, Home/End, Tab, Enter, Backspace, Delete, PgUp/PgDn)

use gpui::{
    actions, prelude::*, px, App, ClipboardItem, Context, Entity, FocusHandle, KeyBinding,
    KeyDownEvent, Window,
};

use crate::runtime_bridge::RuntimeBridge;
use crate::ui::{ContextMenuEntry, ContextMenuItem, StudioContextMenu, StudioIcon};

mod grid;
mod render;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub use grid::resolve_vt100_color;
pub use grid::{
    build_terminal_row_runs, compute_terminal_grid, key_event_to_pty_bytes, TERM_CELL_HEIGHT_PX,
    TERM_CELL_WIDTH_PX, TERM_FONT_SIZE_PX, TERM_PAD_X_PX, TERM_PAD_Y_PX,
};

actions!(
    terminal_pane,
    [
        TerminalCopy,
        TerminalPaste,
        TerminalNewTab,
        TerminalCloseTab
    ]
);

/// Display label for a terminal tab: shows `~` when rooted at the user's home
/// directory in folderless mode, otherwise the trailing folder/title segment.
pub fn format_terminal_tab_title(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return "~".to_string();
    }
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from);
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    if let Some(h) = home {
        let norm = |s: &str| s.trim_end_matches(['/', '\\']).replace('\\', "/");
        #[cfg(windows)]
        let matches_home = norm(trimmed).eq_ignore_ascii_case(&norm(&h.to_string_lossy()));
        #[cfg(not(windows))]
        let matches_home = norm(trimmed) == norm(&h.to_string_lossy());
        if matches_home {
            return "~".to_string();
        }
    }
    trimmed
        .rsplit_once(['/', '\\'])
        .map(|(_, f)| if f.is_empty() { trimmed } else { f })
        .unwrap_or(trimmed)
        .to_string()
}

pub fn register_terminal_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-c", TerminalCopy, Some("TerminalPane")),
        KeyBinding::new("ctrl-shift-v", TerminalPaste, Some("TerminalPane")),
        KeyBinding::new("ctrl-shift-t", TerminalNewTab, Some("TerminalPane")),
        KeyBinding::new("ctrl-shift-w", TerminalCloseTab, Some("TerminalPane")),
    ]);
}

pub struct TerminalPaneView {
    bridge: Entity<RuntimeBridge>,
    focus_handle: FocusHandle,
    last_viewport_px: (f32, f32),
    context_menu: Option<Entity<StudioContextMenu>>,
    hide_new_button: bool,
    last_observer_key: u64,
}

impl TerminalPaneView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let initial_key = bridge.read(cx).terminal_observer_key();
        cx.observe(&bridge, |this, b, cx| {
            let key = b.read(cx).terminal_observer_key();
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            cx.notify();
        })
        .detach();
        Self {
            bridge,
            focus_handle: cx.focus_handle(),
            last_viewport_px: (0.0, 0.0),
            context_menu: None,
            hide_new_button: false,
            last_observer_key: initial_key,
        }
    }

    pub fn with_hide_new_button(mut self, hide: bool) -> Self {
        self.hide_new_button = hide;
        self
    }

    fn clear_active_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self
            .bridge
            .read_with(cx, |b, _| b.active_terminal_id.clone())
        {
            self.bridge.update(cx, |b, cx| {
                if let Some(term) = b.terminals.iter_mut().find(|t| t.terminal_id == id) {
                    term.parser.process(b"\x1b[2J\x1b[H");
                    term.scroll_offset = 0;
                    cx.notify();
                }
            });
        }
    }

    fn open_context_menu(
        &mut self,
        event: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let has_term = self
            .bridge
            .read_with(cx, |b, _| b.active_terminal_id.is_some());
        let has_clip = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|t| !t.is_empty());

        let this_copy = cx.entity().clone();
        let this_paste = this_copy.clone();
        let this_clear = this_copy.clone();
        let this_new = this_copy.clone();
        let this_dismiss = this_copy.clone();

        let entries = vec![
            ContextMenuEntry::Action(
                ContextMenuItem::new("term-copy", "Copy Screen", move |w, cx| {
                    this_copy.update(cx, |v, cx| v.on_copy(&TerminalCopy, w, cx));
                })
                .with_icon(StudioIcon::Copy)
                .with_shortcut("Ctrl+Shift+C")
                .disabled(!has_term),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("term-paste", "Paste", move |w, cx| {
                    this_paste.update(cx, |v, cx| v.on_paste(&TerminalPaste, w, cx));
                })
                .with_shortcut("Ctrl+Shift+V")
                .disabled(!has_term || !has_clip),
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Action(
                ContextMenuItem::new("term-clear", "Clear Terminal", move |_, cx| {
                    this_clear.update(cx, |v, cx| v.clear_active_terminal(cx));
                })
                .with_icon(StudioIcon::Trash)
                .disabled(!has_term),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("term-new", "New Terminal", move |w, cx| {
                    this_new.update(cx, |v, cx| v.on_new_tab(&TerminalNewTab, w, cx));
                })
                .with_icon(StudioIcon::Plus)
                .with_shortcut("Ctrl+Shift+T"),
            ),
        ];

        let theme = self.bridge.read(cx).theme();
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

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    pub fn ensure_initial_terminal(&mut self, cx: &mut Context<Self>) {
        let (has_term, cols, rows) = self.bridge.read_with(cx, |b, _| {
            (
                !b.terminals.is_empty(),
                b.last_terminal_cols,
                b.last_terminal_rows,
            )
        });
        if !has_term {
            self.bridge
                .update(cx, |b, cx| b.create_terminal(cols, rows, cx));
        }
    }

    fn restart_active_terminal(&mut self, cx: &mut Context<Self>) {
        let (active_id, cols, rows) = self.bridge.read_with(cx, |b, _| {
            (
                b.active_terminal_id.clone(),
                b.last_terminal_cols,
                b.last_terminal_rows,
            )
        });
        self.bridge.update(cx, |b, cx| {
            if let Some(id) = active_id {
                b.close_terminal(&id, cx);
            }
            b.create_terminal(cols, rows, cx);
        });
    }

    fn on_copy(&mut self, _: &TerminalCopy, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.bridge.read_with(cx, |b, _| {
            b.active_terminal_id
                .as_deref()
                .and_then(|id| b.terminals.iter().find(|t| t.terminal_id == id))
                .map(|t| t.parser.screen().contents())
                .unwrap_or_default()
        });
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn on_paste(&mut self, _: &TerminalPaste, _: &mut Window, cx: &mut Context<Self>) {
        let active_id = self
            .bridge
            .read_with(cx, |b, _| b.active_terminal_id.clone());
        let Some(id) = active_id else {
            return;
        };
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
            self.bridge
                .update(cx, |b, _| b.send_terminal_input(&id, &normalized));
        }
    }

    fn on_new_tab(&mut self, _: &TerminalNewTab, _: &mut Window, cx: &mut Context<Self>) {
        let (cols, rows) = self
            .bridge
            .read_with(cx, |b, _| (b.last_terminal_cols, b.last_terminal_rows));
        self.bridge
            .update(cx, |b, cx| b.create_terminal(cols, rows, cx));
    }

    fn on_close_tab(&mut self, _: &TerminalCloseTab, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self
            .bridge
            .read_with(cx, |b, _| b.active_terminal_id.clone())
        {
            self.bridge.update(cx, |b, cx| b.close_terminal(&id, cx));
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes) = key_event_to_pty_bytes(event) else {
            return;
        };
        let active_id = self
            .bridge
            .read_with(cx, |b, _| b.active_terminal_id.clone());
        if let Some(id) = active_id {
            cx.stop_propagation();
            self.bridge.update(cx, |b, _| {
                if let Some(term) = b.terminals.iter_mut().find(|t| t.terminal_id == id) {
                    term.scroll_to_bottom();
                }
                b.send_terminal_input(&id, &bytes);
            });
            cx.notify();
        }
    }

    fn on_scroll_wheel(
        &mut self,
        event: &gpui::ScrollEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let delta_y = f32::from(event.delta.pixel_delta(px(TERM_CELL_HEIGHT_PX)).y);
        let lines = (delta_y / TERM_CELL_HEIGHT_PX).round() as isize;
        if lines == 0 {
            return;
        }
        let active_id = self
            .bridge
            .read_with(cx, |b, _| b.active_terminal_id.clone());
        if let Some(id) = active_id {
            self.bridge.update(cx, |b, cx| {
                if let Some(term) = b.terminals.iter_mut().find(|t| t.terminal_id == id) {
                    term.scroll_by(lines);
                }
                cx.notify();
            });
        }
    }
}
