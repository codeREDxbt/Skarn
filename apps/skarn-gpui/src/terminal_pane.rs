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
    actions, canvas, div, prelude::*, px, rgb, App, ClipboardItem, Context, ElementId, Entity,
    FocusHandle, Focusable, FontStyle, FontWeight, KeyBinding, KeyDownEvent, MouseButton, Render,
    Rgba, SharedString, Window,
};

use crate::runtime_bridge::{RuntimeBridge, TerminalSessionBuffer};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_SM, SPACE_1, SPACE_2, SPACE_HALF,
    TYPE_BADGE, TYPE_META,
};
use crate::ui::{
    icon, ButtonVariant, ContextMenuEntry, ContextMenuItem, StudioButton, StudioContextMenu,
    StudioEmptyState, StudioIcon, ICON_SM,
};

pub const TERM_FONT_SIZE_PX: f32 = 12.0;
pub const TERM_CELL_WIDTH_PX: f32 = 7.6;
pub const TERM_CELL_HEIGHT_PX: f32 = 17.0;
pub const TERM_PAD_X_PX: f32 = 12.0;
pub const TERM_PAD_Y_PX: f32 = 8.0;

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

/// Compute clamped `(cols, rows)` PTY dimensions for a viewport pixel rectangle.
pub fn compute_terminal_grid(
    width_px: f32,
    height_px: f32,
    cell_w_px: f32,
    cell_h_px: f32,
) -> (u16, u16) {
    let usable_w = (width_px - TERM_PAD_X_PX * 2.0).max(cell_w_px * 2.0);
    let usable_h = (height_px - TERM_PAD_Y_PX * 2.0).max(cell_h_px);
    let cols = (usable_w / cell_w_px.max(1.0)).floor() as u32;
    let rows = (usable_h / cell_h_px.max(1.0)).floor() as u32;
    (cols.clamp(2, 500) as u16, rows.clamp(1, 200) as u16)
}

/// Map an xterm 256-color index (`0..=255`) using the calibrated 16-color mineral
/// palette for indices `0..=15`, standard 6x6x6 cube for `16..=231`, and grayscale ramp for `232..=255`.
pub fn xterm_256_color(idx: u8, palette: &[Rgba; 16]) -> Rgba {
    if idx < 16 {
        return palette[idx as usize];
    }
    if idx < 232 {
        let cube = idx - 16;
        let r = cube / 36;
        let g = (cube % 36) / 6;
        let b = cube % 6;
        let level = |v: u8| -> u32 {
            if v == 0 {
                0
            } else {
                55 + (v as u32) * 40
            }
        };
        let hex = (level(r) << 16) | (level(g) << 8) | level(b);
        return rgb(hex);
    }
    let gray = 8 + ((idx - 232) as u32) * 10;
    rgb((gray << 16) | (gray << 8) | gray)
}

/// Resolve a `vt100::Color` into a GPUI `Rgba` using the active mineral theme palette.
pub fn resolve_vt100_color(color: vt100::Color, default_color: Rgba, palette: &[Rgba; 16]) -> Rgba {
    match color {
        vt100::Color::Default => default_color,
        vt100::Color::Idx(idx) => xterm_256_color(idx, palette),
        vt100::Color::Rgb(r, g, b) => {
            let hex = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
            rgb(hex)
        }
    }
}

/// Translate a GPUI `KeyDownEvent` into the exact byte/escape sequence expected by a PTY.
/// Returns `None` for modifier combos handled as UI shortcuts (e.g. `Ctrl+Shift+C/V`, `Ctrl+J`).
pub fn key_event_to_pty_bytes(event: &KeyDownEvent) -> Option<String> {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;

    // Preserve UI/dock/clipboard shortcuts
    if mods.control && mods.shift {
        return None;
    }
    if mods.alt && !mods.control && ks.key.len() == 1 {
        let ch = ks.key.chars().next()?;
        return Some(format!("\x1b{ch}"));
    }
    if mods.control && !mods.alt {
        match ks.key.as_str() {
            "j" | "`" | "backtick" | "," => return None,
            "c" => return Some("\x03".to_string()),
            "d" => return Some("\x04".to_string()),
            "l" => return Some("\x0c".to_string()),
            "z" => return Some("\x1a".to_string()),
            "a" => return Some("\x01".to_string()),
            "e" => return Some("\x05".to_string()),
            "k" => return Some("\x0b".to_string()),
            "u" => return Some("\x15".to_string()),
            "w" => return Some("\x17".to_string()),
            "r" => return Some("\x12".to_string()),
            k if k.len() == 1 => {
                let b = k.to_ascii_lowercase().as_bytes()[0];
                if b.is_ascii_lowercase() {
                    let ctrl = (b - b'a' + 1) as char;
                    return Some(ctrl.to_string());
                }
            }
            _ => {}
        }
    }

    match ks.key.as_str() {
        "enter" => Some("\r".to_string()),
        "backspace" => Some("\x7f".to_string()),
        "tab" => {
            if mods.shift {
                Some("\x1b[Z".to_string())
            } else {
                Some("\t".to_string())
            }
        }
        "escape" => Some("\x1b".to_string()),
        "up" => Some("\x1b[A".to_string()),
        "down" => Some("\x1b[B".to_string()),
        "right" => Some("\x1b[C".to_string()),
        "left" => Some("\x1b[D".to_string()),
        "home" => Some("\x1b[H".to_string()),
        "end" => Some("\x1b[F".to_string()),
        "pageup" => Some("\x1b[5~".to_string()),
        "pagedown" => Some("\x1b[6~".to_string()),
        "delete" => Some("\x1b[3~".to_string()),
        "space" => Some(" ".to_string()),
        _ => ks.key_char.clone().filter(|s| !s.is_empty()).or_else(|| {
            if !mods.control && !mods.alt && !mods.platform && ks.key.chars().count() == 1 {
                Some(ks.key.clone())
            } else {
                None
            }
        }),
    }
}

/// Coalesced styled run within one terminal row for fast GPU rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct StyledCellRun {
    pub text: String,
    pub fg: Rgba,
    pub bg: Option<Rgba>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// Build coalesced styled runs for a single `vt100::Screen` row, including optional block cursor overlay.
pub fn build_terminal_row_runs(
    screen: &vt100::Screen,
    row: u16,
    cols: u16,
    cursor_col: Option<u16>,
    t: StudioTheme,
    palette: &[Rgba; 16],
) -> Vec<StyledCellRun> {
    let default_fg = t.ink_primary;
    let default_bg = t.well;
    let mut runs: Vec<StyledCellRun> = Vec::new();

    for col in 0..cols {
        let Some(cell) = screen.cell(row, col) else {
            continue;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        let is_cursor = cursor_col == Some(col);
        let raw_fg = resolve_vt100_color(cell.fgcolor(), default_fg, palette);
        let raw_bg = resolve_vt100_color(cell.bgcolor(), default_bg, palette);
        let (fg, bg) = if is_cursor {
            (t.pyrite_ink, Some(t.pyrite))
        } else if cell.inverse() {
            (raw_bg, Some(raw_fg))
        } else {
            let fg_eff = if cell.dim() {
                raw_fg.alpha(0.65)
            } else {
                raw_fg
            };
            let bg_opt = (cell.bgcolor() != vt100::Color::Default).then_some(raw_bg);
            (fg_eff, bg_opt)
        };

        let bold = cell.bold();
        let italic = cell.italic();
        let underline = cell.underline();
        let ch = if cell.has_contents() {
            cell.contents()
        } else {
            " "
        };

        if let Some(last) = runs.last_mut() {
            if last.fg == fg
                && last.bg == bg
                && last.bold == bold
                && last.italic == italic
                && last.underline == underline
            {
                last.text.push_str(ch);
                continue;
            }
        }
        runs.push(StyledCellRun {
            text: ch.to_string(),
            fg,
            bg,
            bold,
            italic,
            underline,
        });
    }

    runs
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

    fn render_tab_bar(
        &self,
        tabs: &[(String, String, Option<i32>)],
        active_id: Option<&str>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .h(px(28.0))
            .w_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.grid_minor)
            .px(px(SPACE_2))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .child(
                div()
                    .id("terminal-tabs-strip")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .overflow_x_scroll()
                    .children(
                        tabs.iter()
                            .enumerate()
                            .map(|(ix, (tid, title, exit_code))| {
                                let is_active = active_id == Some(tid.as_str());
                                let select_id = tid.clone();
                                let close_id = tid.clone();
                                let short_title = format_terminal_tab_title(title);
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "term-tab-{ix}"
                                    ))))
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if is_active {
                                        t.elevated
                                    } else {
                                        t.surface.alpha(0.0)
                                    })
                                    .border_1()
                                    .border_color(if is_active {
                                        t.grid_minor
                                    } else {
                                        t.surface.alpha(0.0)
                                    })
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.select_terminal(select_id.clone(), cx)
                                        });
                                        this.focus(window, cx);
                                    }))
                                    .child(icon(
                                        StudioIcon::Terminal,
                                        ICON_SM,
                                        if is_active { t.pyrite } else { t.ink_muted },
                                    ))
                                    .child(
                                        div()
                                            .max_w(px(140.0))
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .text_color(if is_active {
                                                t.ink_bright
                                            } else {
                                                t.ink_secondary
                                            })
                                            .child(short_title),
                                    )
                                    .when_some(*exit_code, |el, code| {
                                        el.child(
                                            div()
                                                .px(px(SPACE_1))
                                                .rounded(px(RADIUS_1))
                                                .bg(if code == 0 { t.ok_well } else { t.err_well })
                                                .font_family(FONT_MONO)
                                                .font_features(tabular_nums())
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(if code == 0 { t.ok } else { t.err })
                                                .child(format!("exit {code}")),
                                        )
                                    })
                                    .child(
                                        StudioButton::icon_only(
                                            ElementId::Name(SharedString::from(format!(
                                                "term-tab-close-{ix}"
                                            ))),
                                            t,
                                            StudioIcon::Close,
                                            20.0,
                                            t.ink_muted,
                                            t.surface_active,
                                        )
                                        .tooltip(crate::ui::studio_tooltip(t, "Close terminal"))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.bridge.update(cx, |b, cx| {
                                                    b.close_terminal(&close_id, cx)
                                                });
                                            }),
                                        ),
                                    )
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_HALF))
                    .flex_shrink_0()
                    .when(active_id.is_some(), |acts| {
                        acts.child(
                            StudioButton::icon_only(
                                "terminal-clear-btn",
                                t,
                                StudioIcon::Eraser,
                                20.0,
                                t.ink_muted,
                                t.surface_hover,
                            )
                            .tooltip(crate::ui::studio_tooltip(t, "Clear terminal screen"))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.clear_active_terminal(cx);
                                    this.focus(window, cx);
                                },
                            )),
                        )
                        .child(
                            StudioButton::icon_only(
                                "terminal-restart-btn",
                                t,
                                StudioIcon::Refresh,
                                20.0,
                                t.ink_muted,
                                t.surface_hover,
                            )
                            .tooltip(crate::ui::studio_tooltip(t, "Restart terminal"))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.restart_active_terminal(cx);
                                    this.focus(window, cx);
                                },
                            )),
                        )
                    })
                    .when(!self.hide_new_button, |acts| {
                        acts.child(
                            StudioButton::new(
                                "terminal-new-btn",
                                "New",
                                t,
                                ButtonVariant::Ghost,
                                Some(StudioIcon::Plus),
                                false,
                            )
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    let (cols, rows) = this.bridge.read_with(cx, |b, _| {
                                        (b.last_terminal_cols, b.last_terminal_rows)
                                    });
                                    this.bridge
                                        .update(cx, |b, cx| b.create_terminal(cols, rows, cx));
                                    this.focus(window, cx);
                                },
                            )),
                        )
                    }),
            )
    }

    fn render_grid(
        &self,
        term: &TerminalSessionBuffer,
        focused: bool,
        t: StudioTheme,
    ) -> impl IntoElement {
        let palette = t.ansi_palette();
        let screen = term.parser.screen();
        let (rows_nz, cols_nz) = screen.size();
        let rows = rows_nz.get();
        let cols = cols_nz.get();
        let show_cursor = focused && !screen.hide_cursor() && term.scroll_offset == 0;
        let (cursor_row, cursor_col) = screen.cursor_position();

        let rendered_rows: Vec<_> = (0..rows)
            .map(|row| {
                let c_col = (show_cursor && row == cursor_row).then_some(cursor_col);
                let runs = build_terminal_row_runs(screen, row, cols, c_col, t, &palette);
                div()
                    .w_full()
                    .h(px(TERM_CELL_HEIGHT_PX))
                    .flex()
                    .flex_row()
                    .items_center()
                    .children(runs.into_iter().map(|run| {
                        let mut el = div()
                            .font_family(FONT_MONO)
                            .text_size(px(TERM_FONT_SIZE_PX))
                            .line_height(px(TERM_CELL_HEIGHT_PX))
                            .text_color(run.fg)
                            .whitespace_nowrap()
                            .when_some(run.bg, |d, bg| d.bg(bg))
                            .when(run.bold, |d| d.font_weight(FontWeight::BOLD))
                            .when(run.italic, |d| d.italic())
                            .when(run.underline, |d| d.underline())
                            .child(run.text);
                        if run.italic {
                            let _ = FontStyle::Italic;
                        }
                        el = el.flex_shrink_0();
                        el
                    }))
            })
            .collect();

        div()
            .id("terminal-grid-viewport")
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.well)
            .px(px(TERM_PAD_X_PX))
            .py(px(TERM_PAD_Y_PX))
            .overflow_hidden()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .children(rendered_rows)
    }
}

impl Focusable for TerminalPaneView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        let (t, tabs, active_id, has_workspace) = self.bridge.read_with(cx, |b, _| {
            let tabs: Vec<(String, String, Option<i32>)> = b
                .terminals
                .iter()
                .map(|term| (term.terminal_id.clone(), term.title.clone(), term.exit_code))
                .collect();
            (
                b.theme(),
                tabs,
                b.active_terminal_id.clone(),
                b.workspace_root().is_some(),
            )
        });

        let weak_for_resize = cx.entity().downgrade();
        let active_term_id = active_id.clone();
        let resize_probe = canvas(
            move |bounds, _, cx| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                if w > 10.0 && h > 10.0 {
                    let _ = weak_for_resize.update(cx, |this, cx| {
                        let (prev_w, prev_h) = this.last_viewport_px;
                        if (w - prev_w).abs() < 2.0 && (h - prev_h).abs() < 2.0 {
                            return;
                        }
                        this.last_viewport_px = (w, h);
                        let (cols, rows) =
                            compute_terminal_grid(w, h, TERM_CELL_WIDTH_PX, TERM_CELL_HEIGHT_PX);
                        this.bridge.update(cx, |b, _| {
                            b.last_terminal_cols = cols;
                            b.last_terminal_rows = rows;
                            if let Some(tid) = active_term_id.as_deref() {
                                b.resize_terminal(tid, cols, rows);
                            }
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full();

        let body = self.bridge.read_with(cx, |b, _| {
            let active_term = active_id
                .as_deref()
                .and_then(|id| b.terminals.iter().find(|term| term.terminal_id == id))
                .or_else(|| b.terminals.first());
            active_term.map(|term| self.render_grid(term, focused, t).into_any_element())
        });

        div()
            .id("terminal-pane-root")
            .key_context("TerminalPane")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_new_tab))
            .on_action(cx.listener(Self::on_close_tab))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus(window, cx);
                }),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_context_menu))
            .size_full()
            .bg(t.well)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.render_tab_bar(&tabs, active_id.as_deref(), t, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(resize_probe)
                    .child(body.unwrap_or_else(|| {
                        let empty_msg = if has_workspace {
                            "Launch a shell session in the active workspace."
                        } else {
                            "Launch a shell session in your home directory (~)."
                        };
                        StudioEmptyState::render(
                            t,
                            StudioIcon::Terminal,
                            "No terminal open",
                            empty_msg,
                            Some(
                                StudioButton::new(
                                    "terminal-empty-launch-btn",
                                    "New Terminal",
                                    t,
                                    ButtonVariant::Hairline,
                                    Some(StudioIcon::Plus),
                                    false,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ensure_initial_terminal(cx);
                                    this.focus(window, cx);
                                }))
                                .into_any_element(),
                            ),
                        )
                        .into_any_element()
                    })),
            )
            .when_some(self.context_menu.clone(), |el, menu| el.child(menu))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeVariant;

    #[test]
    fn terminal_grid_calculation_clamps_safely() {
        let (cols, rows) =
            compute_terminal_grid(800.0, 240.0, TERM_CELL_WIDTH_PX, TERM_CELL_HEIGHT_PX);
        assert!((95..=105).contains(&cols));
        assert!((12..=14).contains(&rows));

        let (min_c, min_r) =
            compute_terminal_grid(0.0, 0.0, TERM_CELL_WIDTH_PX, TERM_CELL_HEIGHT_PX);
        assert_eq!((min_c, min_r), (2, 1));
    }

    #[test]
    fn ansi_colors_map_cleanly_across_all_three_mineral_themes() {
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            let palette = t.ansi_palette();
            assert_eq!(
                resolve_vt100_color(vt100::Color::Default, t.ink_primary, &palette),
                t.ink_primary
            );
            assert_eq!(
                resolve_vt100_color(vt100::Color::Idx(1), t.ink_primary, &palette),
                palette[1]
            );
            assert_eq!(
                resolve_vt100_color(vt100::Color::Idx(10), t.ink_primary, &palette),
                palette[10]
            );
            assert_eq!(
                resolve_vt100_color(vt100::Color::Rgb(0x12, 0x34, 0x56), t.ink_primary, &palette),
                rgb(0x123456)
            );
        }
    }

    #[test]
    fn vt100_screen_renders_styled_runs_and_cursor_overlay() {
        let t = ThemeVariant::BasaltDark.palette();
        let palette = t.ansi_palette();
        let mut term = TerminalSessionBuffer::new("t1".into(), "pwsh".into(), ".".into(), 20, 4);
        term.push_output("\x1b]0;build-shell\x07\x1b[32mOK\x1b[0m hi");
        assert_eq!(term.title, "build-shell");

        let runs = build_terminal_row_runs(term.parser.screen(), 0, 20, Some(0), t, &palette);
        assert_eq!(runs[0].text, "O");
        assert_eq!(runs[0].bg, Some(t.pyrite));
        assert_eq!(runs[1].text, "K");
        assert_eq!(runs[1].fg, palette[2]);
        assert!(runs.iter().any(|r| r.text.contains(" hi")));

        term.resize(40, 10);
        assert_eq!((term.cols, term.rows), (40, 10));
    }

    #[test]
    fn osc_title_handles_bel_and_st_terminators() {
        assert_eq!(
            crate::runtime_bridge::extract_osc_title("\x1b]0;Skarn\x07hello"),
            Some("Skarn".to_string())
        );
        assert_eq!(
            crate::runtime_bridge::extract_osc_title("\x1b]2;pwsh 7\x1b\\prompt>"),
            Some("pwsh 7".to_string())
        );
        assert_eq!(crate::runtime_bridge::extract_osc_title("plain text"), None);
    }

    #[test]
    fn terminal_buffer_answers_split_dsr_and_da_queries() {
        let mut term = TerminalSessionBuffer::new("t1".into(), "pwsh".into(), ".".into(), 80, 24);
        assert!(term.push_output("boot\x1b[").is_empty());
        let replies = term.push_output("6n");
        assert_eq!(replies, vec!["\x1b[1;5R".to_string()]);
        assert_eq!(term.push_output("\x1b[?6n"), vec!["\x1b[?1;5R".to_string()]);
        assert_eq!(term.push_output("\x1b[5n"), vec!["\x1b[0n".to_string()]);
        assert_eq!(term.push_output("\x1b[c"), vec!["\x1b[?1;2c".to_string()]);
    }
}
