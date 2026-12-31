//! 120 Hz adaptive editorial ink-reveal stream pacer with word-boundary commits,
//! EMA-smoothed reveal velocity, safe UTF-8 / Markdown edge snapping, and a
//! multi-word feathered alpha fade (`0.0 -> 1.0` over `280ms` ease-out cubic).
//!
//! Strictly decouples bursty 40–150ms SSE delta arrival from visual text reveal on
//! the **active streaming tail block** (and the bounded expanded live thinking card).
//! Settled prior Markdown blocks never touch the pacer and remain 100% memoized.

use std::collections::VecDeque;
use std::ops::Range;

use crate::ui::motion::{ease_out_cubic, MAX_DT_SECS, MIN_DT_SECS};

/// Base calm editorial reveal speed (chars/sec) when backlog is small.
pub const BASE_CPS: f32 = 75.0;
/// Catch-up velocity multiplier per unrevealed backlog char (`cps = base + backlog * gain`).
pub const CATCHUP_GAIN: f32 = 6.5;
/// Lower bound on reveal rate (chars/sec).
pub const MIN_CPS: f32 = 75.0;
/// Upper bound on reveal rate (chars/sec) so huge pasted chunks never stall or overshoot abruptly.
pub const MAX_CPS: f32 = 2600.0;
/// EMA smoothing time constant (seconds) for liquid cadence across bursty 40–150ms SSE packets.
pub const CPS_EMA_TAU_SECS: f32 = 0.050;
/// Maximum unbroken token length (chars) before falling back to safe UTF-8 char slicing
/// (e.g. long URLs, SHA hashes, base64 blobs).
pub const MAX_WORD_CHARS: usize = 18;
/// Duration of per-run tail alpha fade (seconds).
pub const FADE_DURATION_SECS: f32 = 0.280;
/// Initial foreground alpha for newly revealed spans (`0.0 -> 1.0`).
pub const FADE_MIN_ALPHA: f32 = 0.0;
/// Maximum retained recently-revealed spans in the active tail ring buffer
/// (deep enough for ~15–25+ trailing words to form one seamless gradient).
pub const MAX_FADE_SPANS: usize = 64;
/// Maximum duration (seconds) for the capped finish-drain glide when a turn completes
/// with unrevealed buffered text (prevents a full-page single-frame pop-in).
pub const FINISH_DRAIN_MAX_SECS: f32 = 0.350;
/// Maximum inline Markdown marker lookback (chars) before flushing a stray unclosed token.
const MAX_EDGE_HOLD_CHARS: usize = 96;

/// One recently revealed byte span decaying toward full opacity (`alpha = 1.0`).
#[derive(Clone, Debug, PartialEq)]
pub struct FadeSpan {
    pub byte_range: Range<usize>,
    pub age_secs: f32,
}

impl FadeSpan {
    /// Current foreground alpha multiplier in `[FADE_MIN_ALPHA, 1.0]`.
    #[inline]
    pub fn alpha(&self) -> f32 {
        let t = (self.age_secs / FADE_DURATION_SECS).clamp(0.0, 1.0);
        FADE_MIN_ALPHA + (1.0 - FADE_MIN_ALPHA) * ease_out_cubic(t)
    }

    #[inline]
    pub fn is_complete(&self) -> bool {
        self.age_secs >= FADE_DURATION_SECS
    }
}

/// Floor `byte_idx` down to a valid UTF-8 character boundary within `text`.
#[inline]
pub fn floor_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Advance `start_byte` by `count` UTF-8 scalar values, stopping at `text.len()`.
fn advance_chars(text: &str, start_byte: usize, count: usize) -> usize {
    let start = floor_char_boundary(text, start_byte);
    if count == 0 || start >= text.len() {
        return start;
    }
    let mut seen = 0usize;
    for (i, ch) in text[start..].char_indices() {
        seen += 1;
        if seen >= count {
            return start + i + ch.len_utf8();
        }
    }
    text.len()
}

/// Snap `desired_byte_len` to a valid UTF-8 boundary that avoids exposing broken
/// mid-token inline Markdown markers (unclosed `` ` ``, `**`, `__`, `~~`, or
/// `[label](url` fragments) at the cut edge so formatting never flickers mid-reveal.
pub fn safe_markdown_reveal_edge(full: &str, desired_byte_len: usize) -> usize {
    let mut edge = floor_char_boundary(full, desired_byte_len);
    if edge == 0 || edge >= full.len() {
        return edge;
    }
    let prefix = &full[..edge];
    // Never hold back more than MAX_EDGE_HOLD_CHARS behind `desired_byte_len`,
    // guaranteeing genuine stray literals in prose never freeze the tail.
    let backlog_after = full[edge..].chars().count();
    let hold_floor = if backlog_after > MAX_EDGE_HOLD_CHARS {
        return edge;
    } else {
        floor_char_boundary(full, edge.saturating_sub(MAX_EDGE_HOLD_CHARS))
    };

    // Determine whether `prefix` is currently inside an unclosed fenced code block.
    // Inside a fenced code block, raw backticks/stars are literal code — do not hold back!
    let in_code_fence = crate::markdown::unclosed_code_fence_marker(prefix).is_some();
    if in_code_fence {
        return edge;
    }

    let line_start = prefix.rfind('\n').map_or(0, |i| i + 1);
    let line = &prefix[line_start..];
    let trimmed_line = line.trim_start();

    // 1. Trailing partial fence opener (` `` ` alone on a line waiting for the 3rd backtick).
    if !trimmed_line.is_empty()
        && trimmed_line.len() < 3
        && trimmed_line.bytes().all(|b| b == b'`' || b == b'~')
        && full[edge..].starts_with(trimmed_line.as_bytes()[0] as char)
    {
        let leading_ws = line.len() - trimmed_line.len();
        let candidate = line_start + leading_ws;
        if candidate >= hold_floor {
            return candidate;
        }
    }

    // 2. Unclosed inline code span on the current line (odd single backtick).
    if let Some(bt_off) = find_unclosed_inline_backtick(line) {
        let candidate = line_start + bt_off;
        if candidate >= hold_floor {
            edge = edge.min(candidate);
        }
    }

    let active_line_end = edge.max(line_start);
    let active_line = &full[line_start..active_line_end];

    // 3. Incomplete inline link `[label](url` fragment (no closing `)` yet).
    if let Some(bracket_off) = find_unclosed_inline_link(active_line) {
        let candidate = line_start + bracket_off;
        if candidate >= hold_floor {
            edge = edge.min(candidate);
        }
    }

    let active_line_end = edge.max(line_start);
    let active_line = &full[line_start..active_line_end];

    // 4. Trailing standalone delimiter fragment (`*`, `**`, `_`, `__`, `~`, `~~`) at the edge.
    let trimmed_end_len = active_line.trim_end_matches(['*', '_', '~']).len();
    if trimmed_end_len < active_line.len() {
        let run_len = active_line.len() - trimmed_end_len;
        if run_len <= 3 {
            let candidate = line_start + trimmed_end_len;
            if candidate >= hold_floor {
                edge = edge.min(candidate);
            }
        }
    }

    // 5. Unclosed `**`, `__`, or `~~` emphasis opener on the active line (skipping inline code).
    let active_line_end = edge.max(line_start);
    let active_line = &full[line_start..active_line_end];
    for marker in ["**", "__", "~~"] {
        if let Some(open_off) = find_unclosed_double_marker(active_line, marker) {
            let candidate = line_start + open_off;
            if candidate >= hold_floor {
                edge = edge.min(candidate);
            }
        }
    }

    floor_char_boundary(full, edge)
}

fn find_unclosed_inline_backtick(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut open: Option<(usize, usize)> = None;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let len = i - start;
            if let Some((_, open_len)) = open {
                if len == open_len {
                    open = None;
                }
            } else {
                open = Some((start, len));
            }
        } else {
            i += 1;
        }
    }
    open.map(|(start, _)| start)
}

fn find_unclosed_inline_link(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut in_code = false;
    let mut last_open_bracket: Option<usize> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => in_code = !in_code,
            b'[' if !in_code => last_open_bracket = Some(i),
            b']' if !in_code && i + 1 < bytes.len() && bytes[i + 1] == b'(' => {
                if let Some(close_paren) = line[i + 2..].find(')') {
                    i = i + 2 + close_paren + 1;
                    last_open_bracket = None;
                    continue;
                }
                return last_open_bracket.or(Some(i));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_unclosed_double_marker(line: &str, marker: &str) -> Option<usize> {
    let mb = marker.as_bytes();
    let bytes = line.as_bytes();
    let mut in_code = false;
    let mut open_pos: Option<usize> = None;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'`' {
            in_code = !in_code;
            i += 1;
            continue;
        }
        if !in_code && bytes[i] == mb[0] && bytes[i + 1] == mb[1] {
            // Skip runs of 3+ identical markers (e.g. `***`) handled conservatively.
            if i + 2 < bytes.len() && bytes[i + 2] == mb[0] {
                i += 1;
                continue;
            }
            if open_pos.is_some() {
                open_pos = None;
            } else {
                open_pos = Some(i);
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    open_pos
}

/// Return `true` when `ch` cleanly separates prose commit units.
#[inline]
fn is_commit_boundary(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            ',' | ';' | ':' | '!' | '?' | '.' | ')' | ']' | '}' | '—' | '–'
        )
}

/// Choose a word / whitespace / punctuation commit boundary from `prev_rev` up to `desired`.
/// - Always commits straight to `full_text.len()` once `desired >= full_text.len()`.
/// - Falls back to safe UTF-8 char slicing at `desired` only when the current unbroken
///   whitespace-delimited token exceeds [`MAX_WORD_CHARS`] (e.g. long URLs or hashes).
/// - Otherwise never slices mid-word; holds back at `prev_rev` until a boundary fits.
fn word_boundary_commit_edge(full_text: &str, prev_rev: usize, desired: usize) -> usize {
    let start = floor_char_boundary(full_text, prev_rev);
    let end = floor_char_boundary(full_text, desired);
    if end >= full_text.len() || end <= start {
        return end;
    }

    let tail = &full_text[start..];
    let mut non_ws_off = 0usize;
    for (i, ch) in tail.char_indices() {
        if !ch.is_whitespace() {
            non_ws_off = i;
            break;
        }
        non_ws_off = i + ch.len_utf8();
    }
    let token_chars = tail[non_ws_off..]
        .chars()
        .take_while(|c| !c.is_whitespace())
        .count();
    if token_chars > MAX_WORD_CHARS {
        return end;
    }

    let slice = &full_text[start..end];
    let mut last_boundary: Option<usize> = None;
    let mut iter = slice.char_indices().peekable();
    while let Some((rel_i, ch)) = iter.next() {
        let after_ch = start + rel_i + ch.len_utf8();
        if is_commit_boundary(ch) {
            last_boundary = Some(after_ch);
        } else if let Some(&(_, next_ch)) = iter.peek() {
            if is_commit_boundary(next_ch) {
                last_boundary = Some(after_ch);
            }
        }
    }

    if last_boundary != Some(end) {
        if let Some(next_after_end) = full_text[end..].chars().next() {
            if is_commit_boundary(next_after_end) {
                last_boundary = Some(end);
            }
        }
    }

    floor_char_boundary(full_text, last_boundary.unwrap_or(start))
}

/// Adaptive 120 Hz reveal cursor + ring-buffer alpha fade state for one streaming block.
#[derive(Clone, Debug)]
pub struct StreamPacer {
    target_byte_len: usize,
    revealed_byte_len: usize,
    pending_char_frac: f32,
    smoothed_cps: f32,
    last_rendered_len: usize,
    fade_spans: VecDeque<FadeSpan>,
    rendered_fade_spans: VecDeque<FadeSpan>,
    preserve_markdown_edges: bool,
    finish_drain_min_cps: Option<f32>,
}

impl Default for StreamPacer {
    fn default() -> Self {
        Self::new_markdown()
    }
}

impl StreamPacer {
    /// Create a pacer that snaps away incomplete inline Markdown edges while revealing.
    pub fn new_markdown() -> Self {
        Self {
            target_byte_len: 0,
            revealed_byte_len: 0,
            pending_char_frac: 0.0,
            smoothed_cps: BASE_CPS,
            last_rendered_len: 0,
            fade_spans: VecDeque::with_capacity(MAX_FADE_SPANS),
            rendered_fade_spans: VecDeque::with_capacity(MAX_FADE_SPANS),
            preserve_markdown_edges: true,
            finish_drain_min_cps: None,
        }
    }

    /// Create a pacer for plain text streams (e.g. bounded expanded live thinking prose).
    pub fn new_plain() -> Self {
        Self {
            preserve_markdown_edges: false,
            ..Self::new_markdown()
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn revealed_byte_len(&self) -> usize {
        self.revealed_byte_len
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn target_byte_len(&self) -> usize {
        self.target_byte_len
    }

    /// Target adaptive reveal velocity in characters/sec based on unrevealed backlog.
    pub fn current_cps(&self, full_text: &str) -> f32 {
        let rev = floor_char_boundary(full_text, self.revealed_byte_len);
        let backlog_chars = full_text[rev..].chars().count() as f32;
        (BASE_CPS + backlog_chars * CATCHUP_GAIN).clamp(MIN_CPS, MAX_CPS)
    }

    /// EMA-smoothed reveal velocity (chars/sec) currently pacing the stream.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn smoothed_cps(&self) -> f32 {
        self.smoothed_cps
    }

    /// Immediately expose all bytes up to `byte_len` and clear all in-flight fades.
    pub fn flush(&mut self, byte_len: usize) {
        self.target_byte_len = byte_len;
        self.revealed_byte_len = byte_len;
        self.pending_char_frac = 0.0;
        self.smoothed_cps = BASE_CPS;
        self.finish_drain_min_cps = None;
        self.fade_spans.clear();
        self.rendered_fade_spans.clear();
    }

    /// Begin a capped finish-drain glide so remaining buffered characters reveal smoothly
    /// within `max_secs` (typically [`FINISH_DRAIN_MAX_SECS`]) instead of snapping in one frame.
    /// Returns `true` when unrevealed text remains and the drain was started.
    pub fn start_finish_drain(&mut self, full_text: &str, max_secs: f32) -> bool {
        self.target_byte_len = full_text.len();
        let rev = floor_char_boundary(full_text, self.revealed_byte_len);
        self.revealed_byte_len = rev;
        let backlog_chars = full_text[rev..].chars().count();
        if backlog_chars == 0 || !max_secs.is_finite() || max_secs <= 0.0 {
            self.finish_drain_min_cps = None;
            return !self.is_settled();
        }
        let min_cps = (backlog_chars as f32 / max_secs).max(MIN_CPS);
        self.finish_drain_min_cps = Some(min_cps);
        self.smoothed_cps = self.smoothed_cps.max(min_cps);
        true
    }

    /// Returns `true` while executing a post-turn finish-drain glide.
    #[inline]
    pub fn is_finish_draining(&self) -> bool {
        self.finish_drain_min_cps.is_some()
    }

    /// Synchronize against the latest received text for the active block.
    /// Flushes immediately when `!is_streaming` or `reduce_motion` is enabled.
    pub fn sync_target(&mut self, text: &str, is_streaming: bool, reduce_motion: bool) {
        let next_target = text.len();
        if !is_streaming || reduce_motion {
            self.flush(next_target);
            return;
        }
        self.target_byte_len = next_target;
        if self.revealed_byte_len > next_target {
            self.revealed_byte_len = floor_char_boundary(text, next_target);
            self.fade_spans.retain(|s| s.byte_range.end <= next_target);
        }
        self.revealed_byte_len = floor_char_boundary(text, self.revealed_byte_len);
    }

    /// Advance the reveal cursor and fade ring buffers by `dt_secs` (clamped to `0.001..=0.050` s).
    /// Returns `true` strictly while text remains unrevealed or any fade span is still `< 280ms`.
    pub fn step_dt(&mut self, full_text: &str, dt_secs: f32) -> bool {
        self.target_byte_len = full_text.len();
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return !self.is_settled();
        }
        let dt = dt_secs.clamp(MIN_DT_SECS, MAX_DT_SECS);

        // Age and prune existing raw & rendered fade spans.
        Self::age_and_prune(&mut self.fade_spans, dt);
        Self::age_and_prune(&mut self.rendered_fade_spans, dt);

        let prev_rev = floor_char_boundary(full_text, self.revealed_byte_len);
        self.revealed_byte_len = prev_rev;

        if prev_rev < full_text.len() {
            let effective_cps = if let Some(min_cps) = self.finish_drain_min_cps {
                // During post-turn finish drain, bypass MAX_CPS clamp so huge pages still
                // finish smoothly inside FINISH_DRAIN_MAX_SECS.
                let target = self.current_cps(full_text).max(min_cps);
                self.smoothed_cps = self.smoothed_cps.max(target);
                self.smoothed_cps
            } else {
                let target_cps = self.current_cps(full_text);
                let ema_alpha = (1.0 - (-dt / CPS_EMA_TAU_SECS).exp()).clamp(0.0, 1.0);
                self.smoothed_cps = (self.smoothed_cps
                    + (target_cps - self.smoothed_cps) * ema_alpha)
                    .clamp(MIN_CPS, MAX_CPS);
                self.smoothed_cps
            };
            self.pending_char_frac += effective_cps * dt;
            let whole_chars = self.pending_char_frac.floor() as usize;
            if whole_chars > 0 {
                let desired = advance_chars(full_text, prev_rev, whole_chars);
                let word_candidate = word_boundary_commit_edge(full_text, prev_rev, desired);
                let next_rev = if self.finish_drain_min_cps.is_some() {
                    // Ensure drain completes deterministically without markdown edge stalling.
                    desired.max(word_candidate)
                } else if self.preserve_markdown_edges
                    && word_candidate > prev_rev
                    && word_candidate < full_text.len()
                {
                    let safe = safe_markdown_reveal_edge(full_text, word_candidate);
                    // Avoid stalling forever if the backlog is already larger than MAX_EDGE_HOLD_CHARS.
                    if safe <= prev_rev
                        && full_text[prev_rev..].chars().count() > MAX_EDGE_HOLD_CHARS
                    {
                        word_candidate
                    } else {
                        safe.max(prev_rev)
                    }
                } else {
                    word_candidate
                };

                if next_rev > prev_rev {
                    let consumed_chars = full_text[prev_rev..next_rev].chars().count() as f32;
                    self.pending_char_frac = (self.pending_char_frac - consumed_chars).max(0.0);
                    self.revealed_byte_len = next_rev;
                    if !full_text[prev_rev..next_rev].trim().is_empty() {
                        Self::push_fade_span(&mut self.fade_spans, prev_rev..next_rev);
                    }
                }
            }
            if self.revealed_byte_len >= full_text.len() {
                self.finish_drain_min_cps = None;
            }
        } else {
            self.pending_char_frac = 0.0;
            self.smoothed_cps = BASE_CPS;
            self.finish_drain_min_cps = None;
        }

        !self.is_settled()
    }

    /// Track newly revealed plain-text bytes in the **rendered** `StyledText` coordinate space
    /// so per-run tail alpha fades remain exact across inline code `\u{00A0}` padding, bold
    /// `**`, links `[a](b)`, and headings.
    pub fn record_rendered_len(&mut self, rendered_len: usize) {
        if rendered_len > self.last_rendered_len {
            let start = self.last_rendered_len;
            Self::push_fade_span(&mut self.rendered_fade_spans, start..rendered_len);
        } else if rendered_len < self.last_rendered_len {
            self.rendered_fade_spans.clear();
        }
        self.last_rendered_len = rendered_len;
    }

    /// Reset rendered length tracking when transitioning to a brand-new streaming block.
    pub fn reset_for_new_block(
        &mut self,
        full_text: &str,
        is_streaming: bool,
        reduce_motion: bool,
    ) {
        self.pending_char_frac = 0.0;
        self.smoothed_cps = BASE_CPS;
        self.finish_drain_min_cps = None;
        self.last_rendered_len = 0;
        self.fade_spans.clear();
        self.rendered_fade_spans.clear();
        self.target_byte_len = full_text.len();
        self.revealed_byte_len = if !is_streaming || reduce_motion {
            full_text.len()
        } else {
            0
        };
    }

    /// Safe UTF-8 revealed slice of `full_text` for painting.
    pub fn revealed_slice<'a>(&self, full_text: &'a str) -> &'a str {
        let end = floor_char_boundary(full_text, self.revealed_byte_len);
        &full_text[..end]
    }

    /// Active fade spans in raw markdown byte coordinates (for unit tests and plain streams).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn active_fade_alphas(&self) -> Vec<(Range<usize>, f32)> {
        self.fade_spans
            .iter()
            .filter(|s| !s.is_complete() && s.byte_range.start < s.byte_range.end)
            .map(|s| (s.byte_range.clone(), s.alpha()))
            .collect()
    }

    /// Active fade spans in rendered `StyledText` byte coordinates.
    pub fn active_rendered_fade_alphas(&self) -> Vec<(Range<usize>, f32)> {
        self.rendered_fade_spans
            .iter()
            .filter(|s| !s.is_complete() && s.byte_range.start < s.byte_range.end)
            .map(|s| (s.byte_range.clone(), s.alpha()))
            .collect()
    }

    /// Returns `true` strictly when all text is revealed and all fade spans have completed.
    #[inline]
    pub fn is_settled(&self) -> bool {
        self.revealed_byte_len >= self.target_byte_len
            && self.fade_spans.is_empty()
            && self.rendered_fade_spans.is_empty()
    }

    fn age_and_prune(spans: &mut VecDeque<FadeSpan>, dt: f32) {
        for span in spans.iter_mut() {
            span.age_secs += dt;
        }
        while spans.front().is_some_and(FadeSpan::is_complete) {
            spans.pop_front();
        }
    }

    fn push_fade_span(spans: &mut VecDeque<FadeSpan>, range: Range<usize>) {
        if range.start >= range.end {
            return;
        }
        if spans.len() >= MAX_FADE_SPANS {
            spans.pop_front();
        }
        spans.push_back(FadeSpan {
            byte_range: range,
            age_secs: 0.0,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_pacer_respects_utf8_and_markdown_edges_and_settles_to_idle() {
        // 1. Multi-byte UTF-8 and inline Markdown safety at cut edges.
        let md = "Hello 🌍 with `src/main.rs` and **bold** plus [link](https://example.com) done";
        for i in 0..=md.len() {
            let edge = safe_markdown_reveal_edge(md, i);
            assert!(md.is_char_boundary(edge), "edge {edge} must be valid UTF-8");
            assert!(edge <= i, "edge {edge} must never exceed desired {i}");
        }
        // Cutting inside `` `src/ma `` snaps cleanly before the opening backtick.
        let inside_code = md.find("src/ma").unwrap() + 4;
        assert_eq!(
            safe_markdown_reveal_edge(md, inside_code),
            md.find('`').unwrap()
        );
        // Cutting inside `**bo` snaps cleanly before `**`.
        let inside_bold = md.find("**bold").unwrap() + 4;
        assert_eq!(
            safe_markdown_reveal_edge(md, inside_bold),
            md.find("**bold").unwrap()
        );
        // Cutting inside `[link](https://ex` snaps cleanly before `[`.
        let inside_link = md.find("https://ex").unwrap() + 6;
        assert_eq!(
            safe_markdown_reveal_edge(md, inside_link),
            md.find("[link]").unwrap()
        );

        // 2. Catch-up velocity accelerates smoothly on large backlogs.
        let mut pacer = StreamPacer::new_markdown();
        let small = "hi there";
        let large = "a".repeat(250);
        pacer.sync_target(small, true, false);
        let slow_cps = pacer.current_cps(small);
        pacer.sync_target(&large, true, false);
        let fast_cps = pacer.current_cps(&large);
        assert!(
            fast_cps > slow_cps * 4.0,
            "expected backlog catch-up acceleration: slow={slow_cps}, fast={fast_cps}"
        );
        assert!(fast_cps <= MAX_CPS);

        // 3. Smooth pacing reveals progressively and alpha fades ramp 0.0 -> 1.0 over 280ms.
        let mut pacer = StreamPacer::new_markdown();
        let text = "Smooth liquid streaming 🌍 test.";
        pacer.sync_target(text, true, false);
        let mut saw_progress = false;
        for _ in 0..20 {
            assert!(pacer.step_dt(text, 1.0 / 120.0));
            if pacer.revealed_byte_len() > 0 && pacer.revealed_byte_len() < text.len() {
                saw_progress = true;
                break;
            }
        }
        assert!(
            saw_progress,
            "expected pacer to reveal first word progressively"
        );
        let first_fades = pacer.active_fade_alphas();
        assert!(
            !first_fades.is_empty(),
            "newly revealed span must carry fade"
        );
        let a0 = first_fades[0].1;
        assert!(
            (FADE_MIN_ALPHA..=0.25).contains(&a0),
            "initial fade alpha should bloom from 0.0, got {a0}"
        );

        // Advance until all text is revealed and all fades expire -> idle settled state.
        let mut prev_len = pacer.revealed_byte_len();
        let mut settled = false;
        for _ in 0..300 {
            let active = pacer.step_dt(text, 1.0 / 120.0);
            let cur_len = pacer.revealed_byte_len();
            assert!(text.is_char_boundary(cur_len));
            assert!(cur_len >= prev_len);
            prev_len = cur_len;
            if !active {
                settled = true;
                break;
            }
        }
        assert!(settled, "pacer must settle cleanly once fully revealed");
        assert_eq!(pacer.revealed_byte_len(), text.len());
        assert!(pacer.active_fade_alphas().is_empty());
        assert!(pacer.is_settled());

        // 4. Turn completion and reduce_motion flush immediately with zero active fades.
        let mut flush_pacer = StreamPacer::new_markdown();
        flush_pacer.sync_target("long incoming stream text", true, false);
        assert!(flush_pacer.step_dt("long incoming stream text", 1.0 / 120.0));
        assert!(!flush_pacer.is_settled());
        flush_pacer.sync_target("long incoming stream text", false, false);
        assert_eq!(
            flush_pacer.revealed_byte_len(),
            "long incoming stream text".len()
        );
        assert!(flush_pacer.is_settled());

        let mut rm_pacer = StreamPacer::new_markdown();
        rm_pacer.sync_target("reduced motion instant", true, true);
        assert_eq!(rm_pacer.revealed_byte_len(), "reduced motion instant".len());
        assert!(rm_pacer.is_settled());
    }

    #[test]
    fn word_boundary_ink_reveal_avoids_mid_word_slices_and_feathers_from_zero_alpha() {
        assert_eq!(FADE_DURATION_SECS, 0.280);
        assert_eq!(FADE_MIN_ALPHA, 0.0);
        assert_eq!(MAX_FADE_SPANS, 64);
        assert_eq!(BASE_CPS, 75.0);
        assert_eq!(CATCHUP_GAIN, 6.5);
        assert_eq!(MAX_CPS, 2600.0);

        // 1. Prose words (<= 18 chars) never slice mid-word.
        let prose = "Calm editorial ink flows across clean matte paper without harsh jumps.";
        let mut pacer = StreamPacer::new_markdown();
        pacer.sync_target(prose, true, false);
        let mut prev_rev = 0usize;
        let mut prev_cps = pacer.smoothed_cps();
        let mut cps_ramped_smoothly = false;
        while pacer.revealed_byte_len() < prose.len() {
            let active = pacer.step_dt(prose, 1.0 / 120.0);
            assert!(active);
            let rev = pacer.revealed_byte_len();
            assert!(prose.is_char_boundary(rev));
            if pacer.smoothed_cps() > prev_cps && pacer.smoothed_cps() < pacer.current_cps(prose) {
                cps_ramped_smoothly = true;
            }
            prev_cps = pacer.smoothed_cps();
            if rev > prev_rev && rev < prose.len() {
                let prev_ch = prose[..rev].chars().next_back().unwrap();
                let next_ch = prose[rev..].chars().next().unwrap();
                assert!(
                    is_commit_boundary(prev_ch) || is_commit_boundary(next_ch),
                    "mid-word slice at byte {rev}: {:?} | {:?}",
                    &prose[..rev],
                    &prose[rev..]
                );
                prev_rev = rev;
            }
        }
        assert!(
            cps_ramped_smoothly,
            "EMA smoothed_cps should ramp smoothly toward target_cps"
        );

        // 2. Unbroken token > 18 chars (long URL/hash) safely falls back to UTF-8 char boundary.
        let long_url = "https://example.com/ultra/long/unbroken/path/0123456789abcdef🌍end";
        let mut url_pacer = StreamPacer::new_markdown();
        url_pacer.sync_target(long_url, true, false);
        let mut saw_mid_url_slice = false;
        for _ in 0..40 {
            let _ = url_pacer.step_dt(long_url, 1.0 / 120.0);
            let rev = url_pacer.revealed_byte_len();
            assert!(long_url.is_char_boundary(rev));
            if rev > 0 && rev < long_url.len() {
                saw_mid_url_slice = true;
                break;
            }
        }
        assert!(
            saw_mid_url_slice,
            "unbroken token > 18 chars must slice progressively on UTF-8 boundaries"
        );

        // 3. True 0.0 -> 1.0 alpha ramp over 280ms.
        let fresh = FadeSpan {
            byte_range: 0..4,
            age_secs: 0.0,
        };
        assert_eq!(fresh.alpha(), 0.0);
        let mid = FadeSpan {
            byte_range: 0..4,
            age_secs: FADE_DURATION_SECS * 0.5,
        };
        assert!(mid.alpha() > 0.7 && mid.alpha() < 0.99);
        let done = FadeSpan {
            byte_range: 0..4,
            age_secs: FADE_DURATION_SECS,
        };
        assert_eq!(done.alpha(), 1.0);
        assert!(done.is_complete());

        // 4. >= 32 concurrent feathered spans during a brisk multi-word stream burst,
        //    then clean settle to 0 idle.
        let mut burst = StreamPacer::new_markdown();
        let long_prose = (0..120)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        burst.sync_target(&long_prose, true, false);
        let mut max_concurrent_spans = 0usize;
        for _ in 0..40 {
            let _ = burst.step_dt(&long_prose, 1.0 / 120.0);
            max_concurrent_spans = max_concurrent_spans.max(burst.active_fade_alphas().len());
        }
        assert!(
            max_concurrent_spans >= 32,
            "expected >= 32 concurrent feathered spans during burst, got {max_concurrent_spans}"
        );
        let mut settled = false;
        for _ in 0..400 {
            if !burst.step_dt(&long_prose, 1.0 / 120.0) {
                settled = true;
                break;
            }
        }
        assert!(settled && burst.is_settled() && burst.active_fade_alphas().is_empty());
    }

    #[test]
    fn finish_drain_glides_large_burst_within_cap_and_settles_idle() {
        let mut pacer = StreamPacer::new_markdown();
        let big = (0..300)
            .map(|i| format!("token{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        pacer.sync_target(&big, true, false);
        assert_eq!(pacer.revealed_byte_len(), 0);
        assert!(pacer.start_finish_drain(&big, FINISH_DRAIN_MAX_SECS));
        assert!(pacer.is_finish_draining());

        // First frame reveals a smooth slice, not the entire buffer instantaneously.
        let still_active = pacer.step_dt(&big, 1.0 / 60.0);
        assert!(still_active);
        let after_one = pacer.revealed_byte_len();
        assert!(after_one > 0 && after_one < big.len());

        // Finishes revealing and settles all fades cleanly within FINISH_DRAIN_MAX_SECS + FADE_DURATION_SECS.
        let max_steps =
            ((FINISH_DRAIN_MAX_SECS + FADE_DURATION_SECS) / (1.0 / 60.0)).ceil() as usize + 8;
        let mut settled = false;
        for _ in 0..max_steps {
            if !pacer.step_dt(&big, 1.0 / 60.0) {
                settled = true;
                break;
            }
        }
        assert!(settled && pacer.is_settled() && !pacer.is_finish_draining());
        assert_eq!(pacer.revealed_byte_len(), big.len());
    }
}
