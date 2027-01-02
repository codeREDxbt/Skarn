//! Hand-rolled SSE parser (PLAN.md §4.7, ARCHITECTURE.md §6.3, RISKS.md §3).
//!
//! SSE is a four-line grammar, so we parse it in-house instead of pulling in
//! an `eventsource` crate. The parser is a pure function over a byte buffer:
//! the caller appends network chunks and calls [`parse_sse_event`] until it
//! returns `Ok(None)`, draining the returned byte count from the front of the
//! buffer after each complete event.

use skarn_core::SkarnError;

/// Hard cap on a single event's accumulated `data:` payload (RISKS.md §3).
/// A `data:` field larger than this aborts the stream with
/// `SkarnError::Ai("gateway returned oversized chunk")`.
pub const MAX_DATA_FIELD_BYTES: usize = 1024 * 1024;

/// Slack for the incomplete-line growth guard: a line that has not yet seen
/// its terminator may exceed the cap by the length of the field prefix
/// (`data: ` plus the line ending) before we declare it oversized.
const LINE_GROWTH_SLACK: usize = 1024;

/// UTF-8 byte order mark: stripped once, at the head of the stream.
const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// A single parsed server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// The `data:` field values, joined with `\n` per the SSE spec.
    /// `None` when the event carried no `data:` line at all.
    pub data: Option<String>,
    /// The `event:` field value, if the event carried one.
    pub event_type: Option<String>,
}

/// Parse one complete SSE event from the front of `buf`.
///
/// * `Ok(None)` — the buffer does not hold a complete event yet; append more
///   bytes and call again.
/// * `Ok(Some((event, consumed)))` — a complete event; `consumed` bytes (the
///   event block plus its blank-line terminator) must be drained from the
///   front of the buffer.
/// * `Err(SkarnError::Ai(..))` — the event's `data:` payload exceeded
///   [`MAX_DATA_FIELD_BYTES`], or a line grew past the cap without ever
///   being terminated (unbounded-buffer guard).
///
/// Lines starting with `:` are comments and are skipped. `data:` lines are
/// concatenated with `\n`. `\n\n` and `\r\n\r\n` both terminate an event;
/// LF, CRLF and mixed line endings are accepted inside an event block.
pub fn parse_sse_event(buf: &[u8]) -> Result<Option<(SseEvent, usize)>, SkarnError> {
    let bom = if buf.starts_with(UTF8_BOM) {
        UTF8_BOM.len()
    } else {
        0
    };
    let buf = &buf[bom..];

    let mut cursor = 0usize;
    let mut data: Option<Vec<u8>> = None;
    let mut event_type: Option<String> = None;

    loop {
        // Find the next line ending (LF). CR immediately before an LF is
        // part of the line ending, not the line.
        let Some(rel) = buf[cursor..].iter().position(|&b| b == b'\n') else {
            // The event is still arriving with no blank line terminator yet.
            // Guard against unbounded growth across the whole unfinished event.
            if buf.len() > MAX_DATA_FIELD_BYTES + LINE_GROWTH_SLACK {
                return Err(oversized_chunk());
            }
            return Ok(None);
        };
        let mut line_end = cursor + rel;
        if line_end > cursor && buf[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        let line = &buf[cursor..line_end];
        let next = cursor + rel + 1; // first byte after the LF

        if line.is_empty() {
            // Blank line: the event terminator (SSE spec dispatch step).
            let data = match data {
                Some(bytes) => Some(String::from_utf8(bytes).map_err(|_| {
                    SkarnError::Ai("gateway sent invalid UTF-8 in SSE data".into())
                })?),
                None => None,
            };
            return Ok(Some((SseEvent { data, event_type }, next + bom)));
        }

        if line.first() != Some(&b':') {
            // Lines starting with `:` are comments: skipped entirely.
            let (name, value) = split_field(line);
            match name {
                b"data" => {
                    let payload = data.get_or_insert_with(Vec::new);
                    let join = usize::from(!payload.is_empty());
                    if payload.len() + join + value.len() > MAX_DATA_FIELD_BYTES {
                        return Err(oversized_chunk());
                    }
                    if join == 1 {
                        payload.push(b'\n');
                    }
                    payload.extend_from_slice(value);
                }
                b"event" => {
                    event_type = std::str::from_utf8(value).ok().map(str::to_owned);
                }
                // `id:`, `retry:` and unknown field names are ignored (SSE spec).
                _ => {}
            }
        }

        cursor = next;
        // Bound total buffered bytes for the current event (including comments,
        // `event:`, `id:`, etc.) without rejecting valid multi-event buffers.
        if cursor > MAX_DATA_FIELD_BYTES + LINE_GROWTH_SLACK {
            return Err(oversized_chunk());
        }
    }
}

/// Split an SSE field line into `(name, value)`, stripping the single
/// leading space the spec allows after the colon. A line with no colon is a
/// field name with an empty value.
fn split_field(line: &[u8]) -> (&[u8], &[u8]) {
    match line.iter().position(|&b| b == b':') {
        Some(pos) => {
            let value = &line[pos + 1..];
            let value = if value.first() == Some(&b' ') {
                &value[1..]
            } else {
                value
            };
            (&line[..pos], value)
        }
        None => (line, &[]),
    }
}

fn oversized_chunk() -> SkarnError {
    SkarnError::Ai("gateway returned oversized chunk".into())
}

// ---------------------------------------------------------------------------
// Streaming `<think>...</think>` / `<thinking>...</thinking>` splitter
// ---------------------------------------------------------------------------

const THINK_OPEN_TAGS: [&str; 2] = ["<think>", "<thinking>"];
const THINK_CLOSE_TAGS: [&str; 2] = ["</think>", "</thinking>"];

/// Output of feeding a chunk into [`ThinkTagStreamSplitter`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThinkSplitChunk {
    /// Reasoning delta extracted from inside `<think>...</think>`.
    pub reasoning: String,
    /// Visible assistant prose outside thinking tags.
    pub visible: String,
}

/// Stateful per-round splitter that separates inline `<think>...</think>` and
/// `<thinking>...</thinking>` tags (case-insensitive) from visible content even
/// when tags are split across arbitrary SSE chunk boundaries (e.g. `<thi` + `nk>`
/// or `</th` + `ink>`).
///
/// Construct a fresh instance at the start of every LLM round so `in_think_tag`
/// is always `false` and a malformed tag in Round 1 can never trap Round 2.
#[derive(Debug, Clone, Default)]
pub struct ThinkTagStreamSplitter {
    in_think_tag: bool,
    pending: String,
    active_close_tag: &'static str,
    saw_visible: bool,
    saw_close_tag: bool,
    think_buffer: String,
    after_last_close: String,
}

impl ThinkTagStreamSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    /// True if the splitter is currently inside an unclosed `<think>` block.
    pub fn in_think_tag(&self) -> bool {
        self.in_think_tag
    }

    /// Feed one content delta and return newly confirmed reasoning and visible
    /// text slices. Partial tag suffixes are buffered until the next chunk or
    /// [`Self::flush`].
    pub fn push(&mut self, chunk: &str) -> ThinkSplitChunk {
        if chunk.is_empty() {
            return ThinkSplitChunk::default();
        }
        self.pending.push_str(chunk);
        self.drain(false)
    }

    /// Flush buffered bytes at stream end or a tool-call boundary.
    ///
    /// Safety invariant: if a stream terminates (or transitions to tool calls)
    /// with an unclosed `<think>` tag and **no** visible content was emitted in
    /// this round, recover cleanly instead of swallowing the entire reply:
    /// - If the round contained a `</think>` tag earlier, promote text after
    ///   the last close tag if non-empty.
    /// - Otherwise promote the unclosed think buffer as visible prose so a
    ///   malformed `<think>` never hides the user's answer.
    pub fn flush(&mut self) -> ThinkSplitChunk {
        let mut out = self.drain(true);
        if self.in_think_tag {
            self.in_think_tag = false;
            self.active_close_tag = "";
            if !self.saw_visible && out.visible.trim().is_empty() {
                let recovered = if self.saw_close_tag && !self.after_last_close.trim().is_empty() {
                    self.after_last_close.trim().to_owned()
                } else {
                    self.think_buffer.trim().to_owned()
                };
                if !recovered.is_empty() {
                    out.visible.push_str(&recovered);
                    self.saw_visible = true;
                }
            }
        }
        self.pending.clear();
        out
    }

    fn drain(&mut self, flush_all: bool) -> ThinkSplitChunk {
        let mut out = ThinkSplitChunk::default();

        loop {
            if self.pending.is_empty() {
                break;
            }
            if !self.in_think_tag {
                let lower = self.pending.to_ascii_lowercase();
                if let Some((pos, open_len, close_tag)) = find_earliest_open_tag(&lower) {
                    if pos > 0 {
                        let before = self.pending[..pos].to_owned();
                        self.record_visible(&before, &mut out);
                    }
                    self.pending.drain(..pos + open_len);
                    self.in_think_tag = true;
                    self.active_close_tag = close_tag;
                    continue;
                }
                // Check for stray close tag (e.g. `</think>` with no matching open).
                if let Some((pos, close_len)) = find_earliest_close_tag(&lower) {
                    if pos > 0 {
                        let before = self.pending[..pos].to_owned();
                        self.record_visible(&before, &mut out);
                    }
                    self.pending.drain(..pos + close_len);
                    self.saw_close_tag = true;
                    self.after_last_close.clear();
                    continue;
                }
                let keep = if flush_all {
                    0
                } else {
                    longest_tag_prefix_suffix(&lower, &THINK_OPEN_TAGS)
                        .max(longest_tag_prefix_suffix(&lower, &THINK_CLOSE_TAGS))
                };
                let emit_len = self.pending.len().saturating_sub(keep);
                if emit_len == 0 {
                    break;
                }
                let emit_len = floor_char_boundary(&self.pending, emit_len);
                if emit_len == 0 {
                    break;
                }
                let piece: String = self.pending.drain(..emit_len).collect();
                self.record_visible(&piece, &mut out);
            } else {
                let lower = self.pending.to_ascii_lowercase();
                if lower.len() != self.pending.len() {
                    let s = std::mem::take(&mut self.pending);
                    self.record_reasoning(&s, &mut out);
                    break;
                }
                let close_tag = if self.active_close_tag.is_empty() {
                    "</think>"
                } else {
                    self.active_close_tag
                };
                let close_match = lower
                    .find(close_tag)
                    .map(|p| (p, close_tag.len()))
                    .or_else(|| find_earliest_close_tag(&lower));
                if let Some((pos, close_len)) = close_match {
                    if pos > 0 {
                        let inside = self.pending[..pos].to_owned();
                        self.record_reasoning(&inside, &mut out);
                    }
                    self.pending.drain(..pos + close_len);
                    self.in_think_tag = false;
                    self.active_close_tag = "";
                    self.saw_close_tag = true;
                    self.after_last_close.clear();
                    continue;
                }
                let keep = if flush_all {
                    0
                } else {
                    longest_tag_prefix_suffix(&lower, &THINK_CLOSE_TAGS)
                };
                let emit_len = self.pending.len().saturating_sub(keep);
                if emit_len == 0 {
                    break;
                }
                let emit_len = floor_char_boundary(&self.pending, emit_len);
                if emit_len == 0 {
                    break;
                }
                let piece: String = self.pending.drain(..emit_len).collect();
                self.record_reasoning(&piece, &mut out);
            }
        }

        out
    }

    fn record_visible(&mut self, text: &str, out: &mut ThinkSplitChunk) {
        if !text.trim().is_empty() {
            self.saw_visible = true;
        }
        if self.saw_close_tag {
            self.after_last_close.push_str(text);
        }
        out.visible.push_str(text);
    }

    fn record_reasoning(&mut self, text: &str, out: &mut ThinkSplitChunk) {
        self.think_buffer.push_str(text);
        out.reasoning.push_str(text);
    }
}

fn find_earliest_open_tag(lower: &str) -> Option<(usize, usize, &'static str)> {
    let mut best: Option<(usize, usize, &'static str)> = None;
    for (open, close) in THINK_OPEN_TAGS.iter().zip(THINK_CLOSE_TAGS.iter()) {
        if let Some(pos) = lower.find(open) {
            if best.is_none_or(|(b, _, _)| pos < b) {
                best = Some((pos, open.len(), close));
            }
        }
    }
    best
}

fn find_earliest_close_tag(lower: &str) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for close in THINK_CLOSE_TAGS {
        if let Some(pos) = lower.find(close) {
            if best.is_none_or(|(b, _)| pos < b) {
                best = Some((pos, close.len()));
            }
        }
    }
    best
}

fn longest_tag_prefix_suffix(lower: &str, tags: &[&str]) -> usize {
    let mut best = 0usize;
    let bytes = lower.as_bytes();
    for tag in tags {
        let tb = tag.as_bytes();
        let max_len = bytes.len().min(tb.len().saturating_sub(1));
        for len in (1..=max_len).rev() {
            if len <= best {
                break;
            }
            if bytes.ends_with(&tb[..len]) {
                best = len;
                break;
            }
        }
    }
    best
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Split a completed round's text into `(reasoning, visible)`, safely
/// recovering content when an unclosed `<think>` tag would otherwise swallow
/// the entire reply.
pub fn split_think_content_safe(content: &str) -> (String, String) {
    let mut splitter = ThinkTagStreamSplitter::new();
    let first = splitter.push(content);
    let flushed = splitter.flush();
    let mut reasoning = first.reasoning;
    reasoning.push_str(&flushed.reasoning);
    let mut visible = first.visible;
    visible.push_str(&flushed.visible);
    if visible.trim().is_empty() && !reasoning.trim().is_empty() {
        return (String::new(), reasoning.trim().to_owned());
    }
    (reasoning.trim().to_owned(), visible.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse every complete event out of `buf`, draining as we go, and
    /// return them in order.
    fn parse_all(buf: &mut Vec<u8>) -> Result<Vec<SseEvent>, SkarnError> {
        let mut events = Vec::new();
        while let Some((event, consumed)) = parse_sse_event(buf)? {
            assert!(consumed > 0, "parser must always make progress");
            buf.drain(..consumed);
            events.push(event);
        }
        Ok(events)
    }

    fn data_of(event: &SseEvent) -> Option<&str> {
        event.data.as_deref()
    }

    // ---- The 12 mandatory fixtures from RISKS.md §3 ----

    // 1. Normal case.
    #[test]
    fn normal_case() {
        let mut buf = b"data: {\"choices\":[{\"delta\":{}}]}\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(data_of(&events[0]), Some("{\"choices\":[{\"delta\":{}}]}"));
        assert!(buf.is_empty());
    }

    // 2. Multi-line `data:` fields, concatenated per the SSE spec.
    #[test]
    fn multi_line_data_is_concatenated() {
        let mut buf = b"data: first\ndata: second\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(data_of(&events[0]), Some("first\nsecond"));
    }

    // 3. Comment lines interspersed with data lines.
    #[test]
    fn comment_lines_are_skipped() {
        let mut buf = b": ping\ndata: x\n: keepalive\ndata: y\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(data_of(&events[0]), Some("x\ny"));
    }

    // 4. Event with no `data:` line at all: completes, no data.
    #[test]
    fn event_with_no_data_line() {
        let mut buf = b"event: ping\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(data_of(&events[0]), None);
        assert_eq!(events[0].event_type.as_deref(), Some("ping"));
    }

    // 5. Abrupt close: bytes arrive but the terminator never does.
    #[test]
    fn abrupt_close_returns_none() {
        let mut buf = b"data: {\"x\":1}\n".to_vec();
        assert!(parse_sse_event(&buf).unwrap().is_none());
        // Partial second line, still no terminator.
        buf.extend_from_slice(b"data: {\"par");
        let events = parse_all(&mut buf).unwrap();
        assert!(events.is_empty());
    }

    // 6. Very large single chunk (under the 1 MB cap).
    #[test]
    fn large_single_chunk_under_cap() {
        let payload = "x".repeat(512 * 1024);
        let mut buf = format!("data: {payload}\n\n").into_bytes();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(data_of(&events[0]), Some(payload.as_str()));
    }

    // 7. A `data:` payload split across two chunk boundaries.
    #[test]
    fn payload_split_across_chunk_boundaries() {
        let mut buf = b"data: {\"par".to_vec();
        assert!(parse_sse_event(&buf).unwrap().is_none(), "incomplete");
        buf.extend_from_slice(b"tial\":true}\n\n");
        let (event, consumed) = parse_sse_event(&buf).unwrap().expect("complete");
        assert_eq!(data_of(&event), Some("{\"partial\":true}"));
        assert_eq!(consumed, buf.len());
    }

    // 7b. A multi-byte UTF-8 character split across chunk boundaries.
    #[test]
    fn utf8_split_across_chunk_boundaries() {
        let mut buf = b"data: \xE2\x82".to_vec(); // first 2 bytes of '€'
        assert!(parse_sse_event(&buf).unwrap().is_none());
        buf.extend_from_slice(b"\xAC\n\n");
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(data_of(&events[0]), Some("\u{20AC}"));
    }

    // 8. CRLF line endings (and a CRLF event terminator).
    #[test]
    fn crlf_line_endings() {
        let mut buf = b"data: hello\r\n\r\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(data_of(&events[0]), Some("hello"));
        // Mixed endings: `\n\r\n` is a blank line (LF, then CRLF), so this
        // buffer holds two events, not one.
        let mut buf = b"data: a\n\r\ndata: b\r\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        let datas: Vec<Option<&str>> = events.iter().map(data_of).collect();
        assert_eq!(datas, [Some("a"), Some("b")]);
    }

    // 9. `[DONE]` as the last event.
    #[test]
    fn done_sentinel_as_last_event() {
        let mut buf = b"data: {\"chunk\":1}\n\ndata: [DONE]\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(data_of(&events[1]), Some("[DONE]"));
    }

    // 10. `[DONE]` followed by trailing data: the parser keeps going; the
    // client is the one that stops at the sentinel.
    #[test]
    fn done_followed_by_trailing_data() {
        let mut buf = b"data: a\n\ndata: [DONE]\n\ndata: b\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        let datas: Vec<Option<&str>> = events.iter().map(data_of).collect();
        assert_eq!(datas, [Some("a"), Some("[DONE]"), Some("b")]);
    }

    // 11. Empty data payload.
    #[test]
    fn empty_data_payload() {
        for input in ["data:\n\n", "data: \n\n"] {
            let mut buf = input.as_bytes().to_vec();
            let events = parse_all(&mut buf).unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(data_of(&events[0]), Some(""));
        }
    }

    // 12. Oversized data field: the hard cap trips.
    #[test]
    fn oversized_data_field_trips_cap() {
        let payload = "x".repeat(MAX_DATA_FIELD_BYTES + 1);
        let buf = format!("data: {payload}\n\n").into_bytes();
        let err = parse_sse_event(&buf).unwrap_err();
        assert!(matches!(&err, SkarnError::Ai(msg) if msg.contains("oversized")));
    }

    // ---- Beyond the 12: growth and spec edge cases ----

    // A line that grows past the cap without ever being terminated must not
    // grow the buffer without bound.
    #[test]
    fn unterminated_line_past_cap_errors() {
        let mut buf = b"data: ".to_vec();
        buf.extend(std::iter::repeat_n(
            b'x',
            MAX_DATA_FIELD_BYTES + LINE_GROWTH_SLACK + 1,
        ));
        let err = parse_sse_event(&buf).unwrap_err();
        assert!(matches!(&err, SkarnError::Ai(msg) if msg.contains("oversized")));
    }

    // Multiple events in one buffer, plus a trailing partial event.
    #[test]
    fn multiple_events_and_partial_tail() {
        let mut buf = b"data: a\n\ndata: b\n\ndata: c\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        let datas: Vec<Option<&str>> = events.iter().map(data_of).collect();
        assert_eq!(datas, [Some("a"), Some("b")]);
        assert_eq!(buf, b"data: c\n");
    }

    // Leading blank lines each dispatch a fieldless event (the client skips
    // them): `\n\n` alone is two blank lines.
    #[test]
    fn leading_blank_lines_produce_fieldless_events() {
        let mut buf = b"\n\ndata: x\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(data_of(&events[0]), None);
        assert_eq!(data_of(&events[1]), None);
        assert_eq!(data_of(&events[2]), Some("x"));
    }

    // Unknown field names (`id:`, `retry:`) are ignored per the spec.
    #[test]
    fn unknown_fields_are_ignored() {
        let mut buf = b"id: 7\nretry: 100\ndata: x\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(data_of(&events[0]), Some("x"));
    }

    // A line with no colon is a field name with an empty value: `data` alone
    // contributes an empty data line.
    #[test]
    fn bare_field_name_line() {
        let mut buf = b"data\n\n".to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(data_of(&events[0]), Some(""));
    }

    // A UTF-8 BOM at the head of the stream is stripped.
    #[test]
    fn bom_is_stripped() {
        let mut buf = "\u{FEFF}data: x\n\n".as_bytes().to_vec();
        let events = parse_all(&mut buf).unwrap();
        assert_eq!(data_of(&events[0]), Some("x"));
    }

    // Invalid UTF-8 inside a complete event is an error, not mojibake.
    #[test]
    fn invalid_utf8_data_errors() {
        let buf = b"data: \xFF\xFE\n\n".to_vec();
        let err = parse_sse_event(&buf).unwrap_err();
        assert!(matches!(&err, SkarnError::Ai(msg) if msg.contains("UTF-8")));
    }

    // An empty buffer is simply "no complete event yet".
    #[test]
    fn empty_buffer_is_incomplete() {
        assert!(parse_sse_event(b"").unwrap().is_none());
    }

    #[test]
    fn think_splitter_handles_split_tags_across_chunks() {
        let mut s = ThinkTagStreamSplitter::new();
        let mut reasoning = String::new();
        let mut visible = String::new();
        for chunk in [
            "<thi",
            "nk>step 1 ",
            "plan</th",
            "ink>\n\nFinal ",
            "answer.",
        ] {
            let out = s.push(chunk);
            reasoning.push_str(&out.reasoning);
            visible.push_str(&out.visible);
        }
        let tail = s.flush();
        reasoning.push_str(&tail.reasoning);
        visible.push_str(&tail.visible);
        assert_eq!(reasoning, "step 1 plan");
        assert_eq!(visible, "\n\nFinal answer.");
    }

    #[test]
    fn think_splitter_recovers_unclosed_think_when_visible_is_empty() {
        let mut s = ThinkTagStreamSplitter::new();
        let out = s.push("<think>Here is the actual final answer with no close tag.");
        let tail = s.flush();
        let visible = format!("{}{}", out.visible, tail.visible);
        assert_eq!(
            visible,
            "Here is the actual final answer with no close tag."
        );
    }

    #[test]
    fn fresh_round_splitter_prevents_round1_malformed_think_from_trapping_round2() {
        let mut r1 = ThinkTagStreamSplitter::new();
        let _ = r1.push("<think>unclosed reasoning in round 1");
        assert!(r1.in_think_tag());
        let _ = r1.flush();

        let mut r2 = ThinkTagStreamSplitter::new();
        assert!(!r2.in_think_tag());
        let out = r2.push("Round 2 final answer.");
        let tail = r2.flush();
        assert_eq!(
            format!("{}{}", out.visible, tail.visible),
            "Round 2 final answer."
        );
        assert!(format!("{}{}", out.reasoning, tail.reasoning).is_empty());
    }

    #[test]
    fn parse_sse_event_rejects_unbounded_comment_stream() {
        let oversized = ": keepalive\n".repeat((MAX_DATA_FIELD_BYTES / 12) + 5000);
        let err = parse_sse_event(oversized.as_bytes()).expect_err("must cap total buffer");
        assert!(err.to_string().contains("oversized"));
    }

    #[test]
    fn parse_sse_event_allows_multi_event_buffer_exceeding_single_event_cap() {
        let body = "x".repeat((MAX_DATA_FIELD_BYTES / 2) + 20_000);
        let combined = format!("data: {body}\n\ndata: {body}\n\n");
        assert!(combined.len() > MAX_DATA_FIELD_BYTES + LINE_GROWTH_SLACK);

        let (first, consumed_first) = parse_sse_event(combined.as_bytes())
            .expect("first valid event must parse")
            .expect("first event complete");
        assert_eq!(first.data.as_deref(), Some(body.as_str()));

        let (second, consumed_second) = parse_sse_event(&combined.as_bytes()[consumed_first..])
            .expect("second valid event must parse")
            .expect("second event complete");
        assert_eq!(second.data.as_deref(), Some(body.as_str()));
        assert_eq!(consumed_first + consumed_second, combined.len());

        // A single oversized comment-only event with no blank line still fails.
        let oversized = ": keepalive\n".repeat((MAX_DATA_FIELD_BYTES / 12) + 5000);
        let err = parse_sse_event(oversized.as_bytes()).expect_err("must cap single event");
        assert!(err.to_string().contains("oversized"));
    }
}
