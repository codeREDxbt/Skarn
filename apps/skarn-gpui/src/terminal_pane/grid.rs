use gpui::{rgb, KeyDownEvent, Rgba};

use crate::theme::StudioTheme;

pub const TERM_FONT_SIZE_PX: f32 = 12.0;
pub const TERM_CELL_WIDTH_PX: f32 = 7.6;
pub const TERM_CELL_HEIGHT_PX: f32 = 17.0;
pub const TERM_PAD_X_PX: f32 = 12.0;
pub const TERM_PAD_Y_PX: f32 = 8.0;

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
