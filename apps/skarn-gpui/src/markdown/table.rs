use gpui::{div, prelude::*, px, AnyElement, FontWeight, SharedString};

use crate::theme::{
    lh_ui, tabular_nums, StudioTheme, RADIUS_SM, SPACE_2, SPACE_3, TYPE_COMPACT, TYPE_UI,
};

use super::parser::looks_like_file_path;
use super::render_blocks::{render_inline_paragraph, MarkdownRenderOptions};
use super::selectable::SelectableText;
use super::spans::build_inline_spans_runs_with_pills;
use super::{MdBlock, MdSpan};

/// Extract plain displayed text segments for parsed Markdown blocks, matching the exact
/// segment order and `\n` separators used by `SelectableText` inside `render_block_slice`.
pub fn extract_markdown_blocks_plain_text(blocks: &[MdBlock]) -> String {
    let mut parts = Vec::new();
    collect_markdown_block_segments(blocks, &mut parts);
    parts.join("\n")
}

fn collect_spans_plain_text(spans: &[MdSpan]) -> String {
    let mut out = String::new();
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        out.push_str(&span.text);
    }
    out
}

fn collect_markdown_block_segments(blocks: &[MdBlock], out: &mut Vec<String>) {
    for block in blocks {
        match block {
            MdBlock::Heading { spans, .. } | MdBlock::Paragraph(spans) => {
                out.push(collect_spans_plain_text(spans));
            }
            MdBlock::BlockQuote(inner) => collect_markdown_block_segments(inner, out),
            MdBlock::CodeBlock { code, .. } => {
                out.push(code.clone());
            }
            MdBlock::List { items, .. } => {
                for item in items {
                    collect_markdown_block_segments(&item.blocks, out);
                }
            }
            MdBlock::Table { headers, rows } => {
                for cell in headers {
                    out.push(collect_spans_plain_text(cell));
                }
                for row in rows {
                    for cell in row {
                        out.push(collect_spans_plain_text(cell));
                    }
                }
            }
            MdBlock::Rule => {}
        }
    }
}

/// Minimum and maximum content-aware column floor widths for Markdown tables.
pub const TABLE_MIN_COL_PX: f32 = 96.0;
pub const TABLE_PROSE_MIN_COL_PX: f32 = 140.0;
pub const TABLE_MAX_MIN_COL_PX: f32 = 220.0;

/// Compute content-aware minimum widths for every column in a GFM table so
/// narrow panes scroll horizontally instead of shattering headers or words.
pub fn compute_table_column_min_widths(
    headers: &[Vec<MdSpan>],
    rows: &[Vec<Vec<MdSpan>>],
) -> Vec<f32> {
    let num_cols = headers
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
    if num_cols == 0 {
        return Vec::new();
    }

    let longest_normal_word = |text: &str| -> usize {
        text.split_whitespace()
            .map(|w| {
                w.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | '.' | ':' | ';'))
            })
            .filter(|w| w.chars().count() <= 24)
            .map(|w| w.chars().count())
            .max()
            .unwrap_or(0)
    };

    let mut widths = Vec::with_capacity(num_cols);
    for ci in 0..num_cols {
        let mut header_len = 0usize;
        let mut header_word_max = 0usize;
        if let Some(cell) = headers.get(ci) {
            let plain = collect_spans_plain_text(cell);
            header_len = plain.chars().count();
            header_word_max = longest_normal_word(&plain);
        }

        let mut max_cell_len = 0usize;
        let mut body_word_max = 0usize;
        let mut has_wide_code_or_path = false;
        for row in rows {
            if let Some(cell) = row.get(ci) {
                let plain = collect_spans_plain_text(cell);
                let len = plain.chars().count();
                let code_bonus = cell
                    .iter()
                    .filter(|s| s.code)
                    .map(|s| s.text.chars().count())
                    .sum::<usize>();
                max_cell_len = max_cell_len.max(len + usize::from(code_bonus > 0) * 2);
                body_word_max = body_word_max.max(longest_normal_word(&plain));
                if code_bonus >= 16 || looks_like_file_path(&plain) {
                    has_wide_code_or_path = true;
                }
            }
        }

        let header_floor =
            (header_word_max as f32 * 7.8 + 28.0).max(header_len.min(18) as f32 * 6.8 + 24.0);
        let body_word_floor = body_word_max as f32 * 7.2 + 24.0;
        let prose_floor = if max_cell_len > 28 || has_wide_code_or_path {
            let extra = max_cell_len.saturating_sub(28).min(40) as f32 * 2.0;
            TABLE_PROSE_MIN_COL_PX + extra
        } else {
            TABLE_MIN_COL_PX
        };

        let col_min = TABLE_MIN_COL_PX
            .max(header_floor)
            .max(body_word_floor)
            .max(prose_floor)
            .clamp(TABLE_MIN_COL_PX, TABLE_MAX_MIN_COL_PX);
        widths.push(col_min);
    }

    widths
}

pub(super) fn render_table_block(
    scope_id: &str,
    bi: usize,
    headers: &[Vec<MdSpan>],
    rows: &[Vec<Vec<MdSpan>>],
    is_last_block: bool,
    theme: StudioTheme,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    let col_widths = compute_table_column_min_widths(headers, rows);
    let total_min_w: f32 = col_widths.iter().sum();
    let table_scroll_id = format!("{scope_id}-table-scroll-{bi}");
    let table_scroll_dbg = table_scroll_id.clone();

    let mut inner_table = div().min_w(px(total_min_w)).w_full().flex().flex_col();

    if !headers.is_empty() {
        let hdr_dbg = format!("{scope_id}-th-row-{bi}");
        let mut hdr_row = div()
            .debug_selector(move || hdr_dbg.clone())
            .w_full()
            .bg(theme.surface)
            .border_b_1()
            .border_color(theme.grid_major)
            .flex()
            .flex_row()
            .items_stretch();
        for (ci, &col_w) in col_widths.iter().enumerate() {
            let cell_dbg = format!("{scope_id}-th-{bi}-{ci}");
            let content: AnyElement = if let Some(cell) = headers.get(ci) {
                let (full, runs, pills) = build_inline_spans_runs_with_pills(
                    cell,
                    theme,
                    FontWeight::SEMIBOLD,
                    theme.prose_strong,
                );
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .child(SelectableText::styled_faded_with_pills(
                        SharedString::from(format!("{scope_id}-th-{bi}-{ci}")),
                        full,
                        runs,
                        pills,
                        opts.selection,
                        opts.tail_fade.as_ref(),
                        Some(theme.prose_strong),
                    ))
                    .into_any_element()
            } else {
                div().into_any_element()
            };
            hdr_row = hdr_row.child(
                div()
                    .debug_selector(move || cell_dbg.clone())
                    .flex_grow(1.0)
                    .flex_shrink_0()
                    .flex_basis(px(col_w))
                    .min_w(px(col_w))
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .overflow_hidden()
                    .font_features(tabular_nums())
                    .text_size(px(TYPE_UI))
                    .line_height(px(18.0))
                    .text_color(theme.prose_strong)
                    .child(content),
            );
        }
        inner_table = inner_table.child(hdr_row);
    }

    for (ri, row) in rows.iter().enumerate() {
        let is_last = ri + 1 == rows.len();
        let row_dbg = format!("{scope_id}-tr-{bi}-{ri}");
        let mut r = div()
            .debug_selector(move || row_dbg.clone())
            .w_full()
            .bg(theme.ground)
            .when(!is_last, |d| d.border_b_1().border_color(theme.grid_minor))
            .flex()
            .flex_row()
            .items_stretch();
        for (ci, &col_w) in col_widths.iter().enumerate() {
            let content: AnyElement = if let Some(cell) = row.get(ci) {
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .child(render_inline_paragraph(
                        &format!("{scope_id}-td-{bi}-{ri}-{ci}"),
                        cell,
                        theme,
                        FontWeight::NORMAL,
                        theme.prose_ink,
                        opts,
                    ))
                    .into_any_element()
            } else {
                div().into_any_element()
            };
            r = r.child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink_0()
                    .flex_basis(px(col_w))
                    .min_w(px(col_w))
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .overflow_hidden()
                    .font_features(tabular_nums())
                    .text_size(px(TYPE_COMPACT))
                    .line_height(lh_ui(TYPE_COMPACT))
                    .text_color(theme.prose_ink)
                    .child(content),
            );
        }
        inner_table = inner_table.child(r);
    }

    let table_scroll = div()
        .id(SharedString::from(table_scroll_id))
        .debug_selector(move || table_scroll_dbg.clone())
        .w_full()
        .mb(px(if is_last_block { 0.0 } else { 12.0 }))
        .overflow_x_scroll()
        .restrict_scroll_to_axis()
        .rounded(px(RADIUS_SM))
        .border_1()
        .border_color(theme.grid_minor)
        .bg(theme.ground)
        .on_scroll(|ev, window, cx| {
            let delta = ev.delta.pixel_delta(window.line_height());
            let is_horizontal =
                ev.modifiers.shift || (delta.x.abs() > px(0.0) && delta.x.abs() >= delta.y.abs());
            if is_horizontal {
                cx.stop_propagation();
            }
        })
        .child(inner_table);

    table_scroll.into_any_element()
}
