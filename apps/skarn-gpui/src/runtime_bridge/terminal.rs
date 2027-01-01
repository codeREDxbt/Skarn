/// Active tab inside the Process bottom dock (`Terminal` | `Decisions` | `Workflows`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BottomDockTab {
    #[default]
    Terminal,
    Decisions,
    Workflows,
}

pub const BOTTOM_DOCK_DEFAULT_HEIGHT_PX: f32 = 240.0;
pub const BOTTOM_DOCK_MIN_HEIGHT_PX: f32 = 140.0;
pub const BOTTOM_DOCK_MAX_HEIGHT_PX: f32 = 540.0;
pub const MAX_DECISION_TRACES: usize = 200;
pub const TERMINAL_SCROLLBACK_LINES: usize = 1000;

/// Live terminal session mirrored inside `RuntimeBridge` so tabs persist cleanly
/// across bottom-dock toggles, Inspector tab switches, and peer windows.
pub struct TerminalSessionBuffer {
    pub terminal_id: String,
    pub shell: String,
    pub cwd: String,
    pub title: String,
    pub exit_code: Option<i32>,
    pub cols: u16,
    pub rows: u16,
    pub parser: vt100::Parser,
    pub scroll_offset: usize,
    /// Trailing partial CSI escape sequence retained across chunk boundaries so
    /// PowerShell/ConPTY DSR (`ESC[6n`) handshakes never split and deadlock.
    pending_csi: String,
}

impl TerminalSessionBuffer {
    pub fn new(terminal_id: String, shell: String, cwd: String, cols: u16, rows: u16) -> Self {
        let safe_cols = cols.max(2);
        let safe_rows = rows.max(1);
        let nz_cols = std::num::NonZeroU16::new(safe_cols).expect("non-zero cols");
        let nz_rows = std::num::NonZeroU16::new(safe_rows).expect("non-zero rows");
        let title = shell.clone();
        Self {
            terminal_id,
            shell,
            cwd,
            title,
            exit_code: None,
            cols: safe_cols,
            rows: safe_rows,
            parser: vt100::Parser::new(nz_rows, nz_cols, TERMINAL_SCROLLBACK_LINES),
            scroll_offset: 0,
            pending_csi: String::new(),
        }
    }

    pub fn push_output(&mut self, data: &str) -> Vec<String> {
        self.parser.process(data.as_bytes());
        if let Some(title) = extract_osc_title(data) {
            self.title = title;
        }
        // Keep viewport pinned to bottom if user hasn't scrolled up manually.
        if self.scroll_offset == 0 {
            self.parser.screen_mut().set_scrollback(0);
        }
        self.take_terminal_queries(data)
    }

    /// Scan incoming PTY output for terminal handshake queries that `vt100` does not
    /// answer automatically (notably `ESC[6n` / `ESC[?6n`, which PowerShell waits on
    /// during ConPTY startup). Returns response sequences to write back to the PTY.
    fn take_terminal_queries(&mut self, data: &str) -> Vec<String> {
        let combined = if self.pending_csi.is_empty() {
            data.to_string()
        } else {
            let mut s = std::mem::take(&mut self.pending_csi);
            s.push_str(data);
            s
        };
        let mut replies = Vec::new();
        let bytes = combined.as_bytes();
        let (cursor_row, cursor_col) = self.parser.screen().cursor_position();
        let row_1 = cursor_row.saturating_add(1);
        let col_1 = cursor_col.saturating_add(1);

        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == 0x1b {
                if i + 1 >= bytes.len() {
                    self.pending_csi = "\x1b".to_string();
                    break;
                }
                if bytes[i + 1] == b'[' {
                    // Collect CSI parameter bytes until a final byte (0x40..=0x7E).
                    let mut j = i + 2;
                    while j < bytes.len() && !(0x40..=0x7e).contains(&bytes[j]) {
                        j += 1;
                    }
                    if j >= bytes.len() {
                        // Incomplete CSI sequence; keep only reasonable bounded tail.
                        if bytes.len() - i <= 32 {
                            self.pending_csi = combined[i..].to_string();
                        }
                        break;
                    }
                    let params = &combined[i + 2..j];
                    let final_byte = bytes[j];
                    match (final_byte, params) {
                        (b'n', "6") => replies.push(format!("\x1b[{row_1};{col_1}R")),
                        (b'n', "?6") => replies.push(format!("\x1b[?{row_1};{col_1}R")),
                        (b'n', "5") => replies.push("\x1b[0n".to_string()),
                        (b'c', "") | (b'c', "0") => replies.push("\x1b[?1;2c".to_string()),
                        _ => {}
                    }
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
        replies
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let safe_cols = cols.max(2);
        let safe_rows = rows.max(1);
        if self.cols == safe_cols && self.rows == safe_rows {
            return;
        }
        self.cols = safe_cols;
        self.rows = safe_rows;
        let nz_cols = std::num::NonZeroU16::new(safe_cols).expect("non-zero cols");
        let nz_rows = std::num::NonZeroU16::new(safe_rows).expect("non-zero rows");
        self.parser.screen_mut().set_size(nz_rows, nz_cols);
    }

    pub fn scroll_by(&mut self, delta_lines: isize) {
        let max_scroll = self.parser.screen().scrollback_len();
        let next = if delta_lines < 0 {
            self.scroll_offset
                .saturating_sub(delta_lines.unsigned_abs())
        } else {
            self.scroll_offset
                .saturating_add(delta_lines as usize)
                .min(max_scroll)
        };
        self.scroll_offset = next;
        self.parser.screen_mut().set_scrollback(next);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset = 0;
        self.parser.screen_mut().set_scrollback(0);
    }
}

/// Extract an OSC 0 / OSC 2 window title (`ESC ] 0 ; <title> BEL` or `ESC \`) from PTY output.
pub fn extract_osc_title(data: &str) -> Option<String> {
    let mut last_title = None;
    let mut rest = data;
    while let Some(pos) = rest.find("\x1b]") {
        let after = &rest[pos + 2..];
        let payload = if let Some(s) = after.strip_prefix("0;") {
            s
        } else if let Some(s) = after.strip_prefix("2;") {
            s
        } else {
            rest = after;
            continue;
        };
        let end_bel = payload.find('\x07');
        let end_st = payload.find("\x1b\\");
        let end = match (end_bel, end_st) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(len) = end {
            let trimmed = payload[..len].trim();
            if !trimmed.is_empty() {
                last_title = Some(trimmed.to_string());
            }
            rest = &payload[len..];
        } else {
            break;
        }
    }
    last_title
}
