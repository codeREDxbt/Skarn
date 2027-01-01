//! UTF-16 line/column text edit application against pre-edit snapshots.

use skarn_protocol::{TextChange, TextPosition};

use super::errors::{out_of_bounds_change, WorkspaceError, WsResult};

/// Apply one batch of UTF-16 text edits.
///
/// The wire contract resolves every change against the document *before* the
/// batch, so all ranges are converted to byte offsets against a snapshot of
/// the original text first. Changes must be sorted and non-overlapping; the
/// result is then produced in a single pass. Applying each change against the
/// already-mutated text (the previous behaviour) shifted later ranges and
/// corrupted documents with more than one selection.
pub(super) fn apply_changes_to_text(text: &mut String, changes: &[TextChange]) -> WsResult<()> {
    let mut resolved: Vec<(usize, usize, &str)> = Vec::with_capacity(changes.len());
    for change in changes {
        let start = byte_offset_for(text, change.start)?;
        let end = byte_offset_for(text, change.end)?;
        if start > end {
            return Err(WorkspaceError::new(
                "invalid_change",
                "text change start is after its end",
            ));
        }
        resolved.push((start, end, change.replacement.as_str()));
    }

    for pair in resolved.windows(2) {
        if pair[1].0 < pair[0].1 {
            return Err(WorkspaceError::new(
                "invalid_change",
                "text changes overlap or are out of order",
            ));
        }
    }

    if resolved.is_empty() {
        return Ok(());
    }

    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end, replacement) in resolved {
        output.push_str(&text[cursor..start]);
        output.push_str(replacement);
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    *text = output;
    Ok(())
}

fn byte_offset_for(text: &str, position: TextPosition) -> WsResult<usize> {
    let mut line_start = 0;
    for _ in 0..position.line {
        let Some(newline) = text[line_start..].find('\n') else {
            return Err(out_of_bounds_change(position));
        };
        line_start += newline + 1;
    }
    let line_end = text[line_start..]
        .find('\n')
        .map(|offset| line_start + offset)
        .unwrap_or(text.len());
    let content_end = if line_end > line_start && text.as_bytes()[line_end - 1] == b'\r' {
        line_end - 1
    } else {
        line_end
    };
    if position.utf16_column == 0 {
        return Ok(line_start);
    }

    let line = &text[line_start..content_end];
    let mut units = 0_u32;
    for (byte_offset, character) in line.char_indices() {
        let next = units + character.len_utf16() as u32;
        if next == position.utf16_column {
            return Ok(line_start + byte_offset + character.len_utf8());
        }
        if position.utf16_column < next {
            return Err(out_of_bounds_change(position));
        }
        units = next;
    }
    if units == position.utf16_column {
        Ok(content_end)
    } else {
        Err(out_of_bounds_change(position))
    }
}
