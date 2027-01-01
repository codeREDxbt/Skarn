use super::{
    MAX_OUTPUT_BATCH_BYTES, MAX_OUTPUT_PENDING_BYTES, OUTPUT_FLUSH_INTERVAL, TRUNCATION_MARKER,
};
use std::time::Instant;

// ---------------------------------------------------------------------------
// Output batching.
// ---------------------------------------------------------------------------

/// Accumulates PTY bytes and turns them into bounded, complete-UTF-8 strings.
///
/// The batcher owns the retention rule: bytes that do not decode yet stay for
/// the next push (a multibyte character split across two reads must not become
/// replacement characters), and once the pending buffer exceeds
/// [`MAX_OUTPUT_PENDING_BYTES`] the oldest bytes are dropped and the next flush
/// starts with [`TRUNCATION_MARKER`].
pub(crate) struct OutputBatcher {
    pending: Vec<u8>,
    truncated: bool,
    last_flush: Instant,
}

impl OutputBatcher {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            pending: Vec::new(),
            truncated: false,
            last_flush: now,
        }
    }

    /// Append `bytes` and return the chunks that should be emitted now.
    ///
    /// Flushes when the buffer reaches one batch, when the flush interval has
    /// elapsed, or when retention had to drop bytes.
    pub(crate) fn push(&mut self, bytes: &[u8], now: Instant) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        if self.pending.len() > MAX_OUTPUT_PENDING_BYTES {
            let excess = self.pending.len() - MAX_OUTPUT_PENDING_BYTES;
            // Dropping mid-character is fine: `drain_utf8` replaces an invalid
            // byte sequence rather than panicking.
            self.pending.drain(..excess);
            self.truncated = true;
        }
        if self.pending.len() >= MAX_OUTPUT_BATCH_BYTES
            || self.truncated
            || now.saturating_duration_since(self.last_flush) >= OUTPUT_FLUSH_INTERVAL
        {
            return self.flush(now);
        }
        Vec::new()
    }

    /// Emit everything that is complete UTF-8 now. An incomplete tail stays
    /// buffered. An empty buffer emits nothing.
    pub(crate) fn flush(&mut self, now: Instant) -> Vec<String> {
        self.last_flush = now;
        let mut chunks = Vec::new();
        if self.truncated {
            self.truncated = false;
            chunks.push(TRUNCATION_MARKER.to_string());
        }
        for text in self.drain_utf8() {
            for piece in split_batches(&text) {
                chunks.push(piece);
            }
        }
        chunks
    }

    /// Drain the buffer from the front, returning complete text and retaining
    /// an incomplete multibyte tail.
    fn drain_utf8(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = std::mem::take(&mut self.pending);
        loop {
            match std::str::from_utf8(&rest) {
                Ok(text) => {
                    if !text.is_empty() {
                        out.push(text.to_string());
                    }
                    rest = Vec::new();
                    break;
                }
                Err(error) => {
                    let valid_up_to = error.valid_up_to();
                    if valid_up_to > 0 {
                        out.push(String::from_utf8_lossy(&rest[..valid_up_to]).into_owned());
                    }
                    match error.error_len() {
                        // The tail is an incomplete character: keep it.
                        None => {
                            rest = rest[valid_up_to..].to_vec();
                            break;
                        }
                        // Invalid bytes: keep them as a replacement sequence
                        // and continue after them.
                        Some(len) => {
                            out.push(
                                String::from_utf8_lossy(&rest[..valid_up_to + len]).into_owned(),
                            );
                            rest = rest[valid_up_to + len..].to_vec();
                        }
                    }
                }
            }
        }
        self.pending = rest;
        out
    }
}

/// Split `text` into pieces of at most [`MAX_OUTPUT_BATCH_BYTES`] bytes,
/// always on a character boundary.
fn split_batches(text: &str) -> Vec<String> {
    if text.len() <= MAX_OUTPUT_BATCH_BYTES {
        return vec![text.to_string()];
    }
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + MAX_OUTPUT_BATCH_BYTES).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        // A single character can never exceed 4 bytes, so this makes progress.
        pieces.push(text[start..end].to_string());
        start = end;
    }
    pieces
}
