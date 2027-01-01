use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    px, Font, FontStyle, FontWeight, Hsla, Pixels, Point, StrikethroughStyle, StyledText, TextRun,
    UnderlineStyle,
};

use crate::theme::{StudioTheme, FONT_MONO, FONT_UI};

use super::{MdBlock, MdSpan};

/// Rounded matte inline-code pill metadata painted behind `SelectableText` glyphs
/// so borders and corner radii remain crisp without breaking continuous selection
/// or `tail_fade` byte-offset alignment.
#[derive(Clone, Debug, PartialEq)]
pub struct CodePillStyle {
    pub range: Range<usize>,
    pub bg: Hsla,
    pub border: Hsla,
}

#[inline]
pub(super) fn inline_code_pill_colors(theme: StudioTheme) -> (Hsla, Hsla) {
    let mut bg: Hsla = theme.code_inline_bg.into();
    bg.a = if theme.variant.is_light() { 0.85 } else { 0.72 };
    let border = Hsla::transparent_black();
    (bg, border)
}

#[inline]
pub(super) fn prose_bold_color(theme: StudioTheme, base_color: gpui::Rgba) -> gpui::Rgba {
    if base_color == theme.prose_ink || base_color == theme.ink_primary {
        theme.prose_strong
    } else {
        base_color
    }
}

#[inline]
pub(super) fn prose_italic_color(theme: StudioTheme, base_color: gpui::Rgba) -> gpui::Rgba {
    if base_color == theme.prose_ink || base_color == theme.ink_primary {
        theme.prose_muted
    } else {
        base_color
    }
}

/// Build `(full_text, runs, code_pills)` for rich inline spans using rounded matte pill
/// quads instead of sharp `TextRun.background_color` boxes.
/// Inline-code padding uses non-breaking spaces (`\u{00A0}`) so GPUI never wraps between
/// the leading pad space and the code token.
pub fn build_inline_spans_runs_with_pills(
    spans: &[MdSpan],
    theme: StudioTheme,
    base_weight: FontWeight,
    base_color: gpui::Rgba,
) -> (String, Vec<TextRun>, Vec<CodePillStyle>) {
    let mut full = String::new();
    let mut runs = Vec::new();
    let mut pills = Vec::new();
    let (pill_bg, pill_border) = inline_code_pill_colors(theme);

    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let text = if span.code {
            format!("\u{00A0}{}\u{00A0}", span.text)
        } else {
            span.text.clone()
        };
        let start = full.len();
        let len = text.len();
        full.push_str(&text);

        if span.code {
            pills.push(CodePillStyle {
                range: start..start + len,
                bg: pill_bg,
                border: pill_border,
            });
        }

        let font = if span.code {
            Font {
                family: FONT_MONO.into(),
                weight: if theme.variant.is_light() {
                    FontWeight(450.0)
                } else {
                    FontWeight::NORMAL
                },
                style: FontStyle::Normal,
                ..Default::default()
            }
        } else {
            Font {
                family: FONT_UI.into(),
                weight: if span.bold {
                    FontWeight::SEMIBOLD
                } else {
                    base_weight
                },
                style: if span.italic {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            }
        };

        let is_safe_link = span.link
            && span
                .link_dest
                .as_deref()
                .is_some_and(crate::ui::context_menu::is_safe_http_url);
        let color = if span.code {
            theme.code_inline_ink
        } else if is_safe_link {
            theme.info
        } else if span.bold {
            prose_bold_color(theme, base_color)
        } else if span.italic {
            prose_italic_color(theme, base_color)
        } else {
            base_color
        };

        runs.push(TextRun {
            len,
            font,
            color: color.into(),
            background_color: None,
            underline: is_safe_link.then_some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.info.alpha(0.65).into()),
                wavy: false,
            }),
            strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(theme.prose_muted.into()),
            }),
        });
    }

    (full, runs, pills)
}

/// Build `(full_text, runs)` for rich inline spans (bold, italic, strike, inline `CommitMono` pill, links).
/// Inline-code padding uses non-breaking spaces (`\u{00A0}`) so GPUI never wraps between the leading
/// pad space and the code token.
pub fn build_inline_spans_runs(
    spans: &[MdSpan],
    theme: StudioTheme,
    base_weight: FontWeight,
    base_color: gpui::Rgba,
) -> (String, Vec<TextRun>) {
    let mut full = String::new();
    let mut runs = Vec::new();

    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let text = if span.code {
            format!("\u{00A0}{}\u{00A0}", span.text)
        } else {
            span.text.clone()
        };
        let len = text.len();
        full.push_str(&text);

        let font = if span.code {
            Font {
                family: FONT_MONO.into(),
                weight: if theme.variant.is_light() {
                    FontWeight(450.0)
                } else {
                    FontWeight::NORMAL
                },
                style: FontStyle::Normal,
                ..Default::default()
            }
        } else {
            Font {
                family: FONT_UI.into(),
                weight: if span.bold {
                    FontWeight::SEMIBOLD
                } else {
                    base_weight
                },
                style: if span.italic {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            }
        };

        let is_safe_link = span.link
            && span
                .link_dest
                .as_deref()
                .is_some_and(crate::ui::context_menu::is_safe_http_url);
        let color = if span.code {
            theme.code_inline_ink
        } else if is_safe_link {
            theme.info
        } else if span.bold {
            prose_bold_color(theme, base_color)
        } else if span.italic {
            prose_italic_color(theme, base_color)
        } else {
            base_color
        };

        runs.push(TextRun {
            len,
            font,
            color: color.into(),
            background_color: span.code.then_some(theme.code_inline_bg.into()),
            underline: is_safe_link.then_some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.info.alpha(0.65).into()),
                wavy: false,
            }),
            strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(theme.prose_muted.into()),
            }),
        });
    }

    (full, runs)
}

/// Build a GPUI `StyledText` for rich inline spans (bold, italic, strike, inline `CommitMono` pill, links).
#[allow(dead_code)]
pub fn render_inline_spans(
    spans: &[MdSpan],
    theme: StudioTheme,
    base_weight: FontWeight,
    base_color: gpui::Rgba,
) -> StyledText {
    let (full, runs) = build_inline_spans_runs(spans, theme, base_weight, base_color);
    StyledText::new(full).with_runs(runs)
}

/// Maximum Euclidean pointer travel (in pixels) treated as a stationary click rather than a drag.
pub const SELECTION_DRAG_THRESHOLD_PX: f32 = 3.0;

/// Compute Euclidean pixel distance between two window-space points.
pub fn point_distance_px(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let dx = f32::from(a.x) - f32::from(b.x);
    let dy = f32::from(a.y) - f32::from(b.y);
    (dx * dx + dy * dy).sqrt()
}

/// Clamp `byte_offset` down to a valid UTF-8 character boundary within `s`.
pub fn clamp_to_char_boundary(s: &str, byte_offset: usize) -> usize {
    let mut idx = byte_offset.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Split `runs` at `selected_range.start` and `selected_range.end`, applying
/// `background_color = Some(selection_bg)` strictly to the selected slice while
/// preserving every run's font, weight, style, color, underline, strikethrough,
/// and exact total byte length.
pub fn apply_selection_highlight(
    runs: &[TextRun],
    text_len: usize,
    selected_range: Option<Range<usize>>,
    selection_bg: Hsla,
) -> Vec<TextRun> {
    let Some(range) = selected_range else {
        return runs.to_vec();
    };
    let sel_start = range.start.min(text_len);
    let sel_end = range.end.min(text_len);
    if sel_start >= sel_end || text_len == 0 || runs.is_empty() {
        return runs.to_vec();
    }

    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut cursor = 0usize;

    for run in runs {
        if run.len == 0 {
            continue;
        }
        let run_start = cursor;
        let run_end = cursor + run.len;
        cursor = run_end;

        let overlap_start = run_start.max(sel_start);
        let overlap_end = run_end.min(sel_end);

        if overlap_start >= overlap_end {
            out.push(run.clone());
            continue;
        }

        if run_start < overlap_start {
            let mut before = run.clone();
            before.len = overlap_start - run_start;
            out.push(before);
        }

        let mut mid = run.clone();
        mid.len = overlap_end - overlap_start;
        mid.background_color = Some(selection_bg);
        out.push(mid);

        if overlap_end < run_end {
            let mut after = run.clone();
            after.len = run_end - overlap_end;
            out.push(after);
        }
    }

    out
}

/// Per-block tail alpha fade context threaded strictly during active streaming.
/// Tracks a sequential rendered-byte cursor across segments within a single block so
/// multi-paragraph / multi-row streaming blocks map smoothly without shifting settled text.
#[derive(Clone)]
pub struct TailFadeContext<'a> {
    pub spans: &'a [(Range<usize>, f32)],
    byte_cursor: Rc<Cell<usize>>,
}

impl<'a> TailFadeContext<'a> {
    pub fn new(spans: &'a [(Range<usize>, f32)]) -> Self {
        Self {
            spans,
            byte_cursor: Rc::new(Cell::new(0)),
        }
    }

    /// Reserve a segment inside this block's rendered byte space and return its local fades.
    pub fn next_segment_spans(&self, text_len: usize) -> Vec<(Range<usize>, f32)> {
        let base = self.byte_cursor.get();
        self.byte_cursor.set(base + text_len);
        let seg_end = base + text_len;
        let mut local = Vec::new();
        for (range, alpha) in self.spans {
            let s = range.start.max(base);
            let e = range.end.min(seg_end);
            if s < e && *alpha < 0.999 {
                local.push(((s - base)..(e - base), *alpha));
            }
        }
        local
    }
}

/// Clamp every `(range, alpha)` span strictly onto valid UTF-8 character boundaries of `text`.
/// Prevents `gpui::StyledText::with_runs` from panicking with `"invalid text run"` when
/// streaming Markdown markers collapse or insert multi-byte `\u{00A0}` / punctuation bytes.
pub fn clamp_fade_spans_utf8(
    text: &str,
    fade_spans: &[(Range<usize>, f32)],
) -> Vec<(Range<usize>, f32)> {
    let mut out = Vec::with_capacity(fade_spans.len());
    for (range, alpha) in fade_spans {
        let s = clamp_to_char_boundary(text, range.start);
        let e = clamp_to_char_boundary(text, range.end);
        if s < e && alpha.is_finite() {
            out.push((s..e, alpha.clamp(0.0, 1.0)));
        }
    }
    out
}

/// Split `runs` at active fade boundaries and multiply foreground (and pill background) alpha
/// smoothly while preserving exact font, weight, color RGB, underline, strikethrough, and byte length.
pub fn apply_tail_alpha_fade(
    runs: &[TextRun],
    text_len: usize,
    fade_spans: &[(Range<usize>, f32)],
) -> Vec<TextRun> {
    if fade_spans.is_empty() || text_len == 0 || runs.is_empty() {
        return runs.to_vec();
    }
    let mut out = Vec::with_capacity(runs.len() + fade_spans.len());
    let mut cursor = 0usize;

    for run in runs {
        if run.len == 0 {
            continue;
        }
        let run_start = cursor;
        let run_end = (cursor + run.len).min(text_len);
        cursor += run.len;

        // Collect all split boundaries strictly inside `(run_start, run_end)`.
        let mut cuts = Vec::new();
        for (range, _) in fade_spans {
            if range.start > run_start && range.start < run_end {
                cuts.push(range.start);
            }
            if range.end > run_start && range.end < run_end {
                cuts.push(range.end);
            }
        }
        if cuts.is_empty() {
            let alpha = fade_spans
                .iter()
                .rev()
                .find(|(r, _)| r.start <= run_start && r.end >= run_end)
                .map_or(1.0, |(_, a)| a.clamp(0.0, 1.0));
            let mut piece = run.clone();
            if alpha < 0.999 {
                piece.color.a *= alpha;
                if let Some(bg) = piece.background_color.as_mut() {
                    bg.a *= alpha;
                }
            }
            out.push(piece);
            continue;
        }

        cuts.sort_unstable();
        cuts.dedup();
        let mut sub_start = run_start;
        for cut in cuts.into_iter().chain(std::iter::once(run_end)) {
            if cut <= sub_start {
                continue;
            }
            let alpha = fade_spans
                .iter()
                .rev()
                .find(|(r, _)| r.start <= sub_start && r.end > sub_start)
                .map_or(1.0, |(_, a)| a.clamp(0.0, 1.0));
            let mut piece = run.clone();
            piece.len = cut - sub_start;
            if alpha < 0.999 {
                piece.color.a *= alpha;
                if let Some(bg) = piece.background_color.as_mut() {
                    bg.a *= alpha;
                }
            }
            out.push(piece);
            sub_start = cut;
        }
    }

    out
}

/// UTF-8-safe wrapper around [`apply_tail_alpha_fade`] that guarantees every split boundary
/// lies strictly on a valid UTF-8 character boundary of `text`.
#[cfg(test)]
pub fn apply_tail_alpha_fade_utf8(
    text: &str,
    runs: &[TextRun],
    fade_spans: &[(Range<usize>, f32)],
) -> Vec<TextRun> {
    if fade_spans.is_empty() || text.is_empty() || runs.is_empty() {
        return runs.to_vec();
    }
    let safe_spans = clamp_fade_spans_utf8(text, fade_spans);
    if safe_spans.is_empty() {
        return runs.to_vec();
    }
    apply_tail_alpha_fade(runs, text.len(), &safe_spans)
}

/// Sum plain-text byte length across parsed `MdBlock`s matching the rendered text layout.
pub fn estimate_rendered_block_byte_len(blocks: &[MdBlock]) -> usize {
    fn sum_spans(spans: &[MdSpan]) -> usize {
        spans
            .iter()
            .filter(|s| !s.text.is_empty())
            .map(|s| {
                if s.code {
                    // Matches `\u{00A0}{text}\u{00A0}` (2 bytes each).
                    s.text.len() + 4
                } else {
                    s.text.len()
                }
            })
            .sum()
    }
    let mut total = 0usize;
    for b in blocks {
        match b {
            MdBlock::Heading { spans, .. } | MdBlock::Paragraph(spans) => {
                total += sum_spans(spans);
            }
            MdBlock::BlockQuote(inner) => {
                total += estimate_rendered_block_byte_len(inner);
            }
            MdBlock::CodeBlock { code, .. } => {
                total += code.len();
            }
            MdBlock::List { items, .. } => {
                for item in items {
                    total += estimate_rendered_block_byte_len(&item.blocks);
                }
            }
            MdBlock::Table { headers, rows } => {
                for h in headers {
                    total += sum_spans(h);
                }
                for row in rows {
                    for cell in row {
                        total += sum_spans(cell);
                    }
                }
            }
            MdBlock::Rule => {}
        }
    }
    total
}
