//! Per-tab editor document state backed by `skarn_core::Buffer` (`ropey`).

use std::ops::Range;

use skarn_core::{Buffer, Position};
use skarn_protocol::BufferId;

const MAX_UNDO_HISTORY: usize = 200;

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
    pub(super) last_synced_version: u64,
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

    pub(super) fn utf16_to_char_idx(&self, utf16_offset: usize) -> usize {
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

    pub(super) fn char_idx_to_utf16(&self, char_idx: usize) -> usize {
        let text = self.buffer.text();
        text.chars().take(char_idx).map(char::len_utf16).sum()
    }
}
