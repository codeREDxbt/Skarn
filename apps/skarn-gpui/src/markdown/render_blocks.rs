use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use gpui::{
    div, prelude::*, px, AnyElement, Font, FontStyle, FontWeight, SharedString, StrikethroughStyle,
    TextRun, UnderlineStyle,
};

use crate::theme::{
    lh_prose, lh_tight, tabular_nums, StudioTheme, FONT_MONO, FONT_UI, RADIUS_2, SPACE_1, SPACE_2,
    SPACE_3, SPACE_4, SPACE_HALF, TYPE_BODY, TYPE_COMPACT, TYPE_HEADING,
};
use crate::ui::icons::{icon, StudioIcon};
use crate::ui::ICON_XS;

use super::cache::CachedMdBlock;
use super::code_block::render_code_block;
use super::parser::{looks_like_file_path, looks_like_link_file_path};
use super::selectable::{SelectableText, SelectionContext};
use super::spans::{
    build_inline_spans_runs_with_pills, inline_code_pill_colors, prose_bold_color,
    prose_italic_color, CodePillStyle, TailFadeContext,
};
use super::syntax::compute_highlighted_code_runs;
use super::table::render_table_block;
use super::{
    CodeBlockContextMenuCallback, CopyCodeCallback, MdBlock, MdSpan, OpenFileChipCallback,
    ResolveFileChipCallback, RunCodeCallback, ToggleWrapCallback,
};

/// Options bundle for upgraded Markdown rendering (memoized highlight reuse, wrap toggle,
/// shell `Run`, workspace file chips, context menus, and optional text selection).
pub struct MarkdownRenderOptions<'a> {
    pub copied_key: Option<&'a str>,
    pub wrapped_keys: Option<&'a HashSet<String>>,
    pub on_copy_code: &'a CopyCodeCallback,
    pub on_run_code: Option<&'a RunCodeCallback>,
    pub on_toggle_wrap: Option<&'a ToggleWrapCallback>,
    pub on_code_context_menu: Option<&'a CodeBlockContextMenuCallback>,
    pub resolve_file_path: Option<&'a ResolveFileChipCallback>,
    pub on_open_file: Option<&'a OpenFileChipCallback>,
    pub selection: Option<&'a SelectionContext>,
    pub tail_fade: Option<TailFadeContext<'a>>,
}

/// Render parsed Markdown blocks into a vertical GPUI element tree.
/// `on_copy_code` receives `(block_key, code_string)` when a user clicks a fenced code block's Copy button.
#[allow(dead_code)]
pub fn render_markdown_blocks(
    msg_id: &str,
    blocks: &[MdBlock],
    theme: StudioTheme,
    copied_key: Option<&str>,
    on_copy_code: &CopyCodeCallback,
) -> AnyElement {
    render_markdown_blocks_with_menu(msg_id, blocks, theme, copied_key, on_copy_code, None)
}

/// Same as `render_markdown_blocks`, plus an optional right-click callback for fenced code blocks.
pub fn render_markdown_blocks_with_menu(
    msg_id: &str,
    blocks: &[MdBlock],
    theme: StudioTheme,
    copied_key: Option<&str>,
    on_copy_code: &CopyCodeCallback,
    on_code_context_menu: Option<&CodeBlockContextMenuCallback>,
) -> AnyElement {
    let opts = MarkdownRenderOptions {
        copied_key,
        wrapped_keys: None,
        on_copy_code,
        on_run_code: None,
        on_toggle_wrap: None,
        on_code_context_menu,
        resolve_file_path: None,
        on_open_file: None,
        selection: None,
        tail_fade: None,
    };
    let mut code_counter = 0usize;
    let mut hl_cursor = 0usize;
    render_block_slice(
        msg_id,
        blocks,
        theme,
        None,
        &mut hl_cursor,
        &mut code_counter,
        &opts,
    )
}

/// Render a single pre-cached top-level Markdown block reusing its memoized syntax runs.
pub fn render_single_cached_markdown_block(
    scope_id: &str,
    cached: &Arc<CachedMdBlock>,
    theme: StudioTheme,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    let mut hl_cursor = 0usize;
    let mut code_counter = 0usize;
    render_block_slice(
        scope_id,
        &cached.blocks,
        theme,
        Some(&cached.highlighted_runs),
        &mut hl_cursor,
        &mut code_counter,
        opts,
    )
}

/// Render block-memoized Markdown blocks reusing pre-highlighted `StyledText` runs per cached block.
#[cfg_attr(not(test), allow(dead_code))]
pub fn render_cached_markdown_blocks(
    msg_id: &str,
    cached_blocks: &[Arc<CachedMdBlock>],
    theme: StudioTheme,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    let mut container = div().w_full().flex().flex_col().gap(px(SPACE_3));
    let mut code_counter = 0usize;
    for (ci, cached) in cached_blocks.iter().enumerate() {
        let mut hl_cursor = 0usize;
        container = container.child(render_block_slice(
            &format!("{msg_id}-b{ci}"),
            &cached.blocks,
            theme,
            Some(&cached.highlighted_runs),
            &mut hl_cursor,
            &mut code_counter,
            opts,
        ));
    }
    container.into_any_element()
}

pub(super) fn render_inline_paragraph(
    scope_id: &str,
    spans: &[MdSpan],
    theme: StudioTheme,
    base_weight: FontWeight,
    base_color: gpui::Rgba,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    let can_resolve = opts.resolve_file_path.is_some() && opts.on_open_file.is_some();
    let has_safe_http_link = spans.iter().any(|s| {
        s.link
            && s.link_dest
                .as_deref()
                .is_some_and(crate::ui::context_menu::is_safe_http_url)
    });
    if !can_resolve && !has_safe_http_link {
        let (full, runs, pills) =
            build_inline_spans_runs_with_pills(spans, theme, base_weight, base_color);
        return div()
            .w_full()
            .min_w_0()
            .child(SelectableText::styled_faded_with_pills(
                SharedString::from(format!("{scope_id}-sel")),
                full,
                runs,
                pills,
                opts.selection,
                opts.tail_fade.as_ref(),
                Some(base_color),
            ))
            .into_any_element();
    }

    let resolver = opts.resolve_file_path;
    let noop_opener: OpenFileChipCallback = Arc::new(|_, _, _| {});
    let opener = opts.on_open_file.unwrap_or(&noop_opener);

    let mut full = String::new();
    let mut runs = Vec::new();
    let mut pills = Vec::new();
    let (pill_bg, pill_border) = inline_code_pill_colors(theme);
    let mut clickable_ranges: Vec<Range<usize>> = Vec::new();
    let mut clickable_paths: Vec<String> = Vec::new();

    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let candidate = if span.code && looks_like_file_path(&span.text) {
            Some(span.text.as_str())
        } else if span.link {
            span.link_dest
                .as_deref()
                .filter(|d| looks_like_link_file_path(d))
        } else {
            None
        };
        let resolved = candidate.and_then(|c| resolver.and_then(|r| r(c)));
        let safe_external_url = if resolved.is_none() && span.link {
            span.link_dest
                .as_deref()
                .filter(|d| crate::ui::context_menu::is_safe_http_url(d))
                .map(|d| d.trim().to_string())
        } else {
            None
        };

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

        if let Some(rel_path) = resolved {
            clickable_ranges.push(start..start + len);
            clickable_paths.push(rel_path);
            runs.push(TextRun {
                len,
                font: Font {
                    family: FONT_MONO.into(),
                    weight: if theme.variant.is_light() {
                        FontWeight(450.0)
                    } else {
                        FontWeight::NORMAL
                    },
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                color: theme.ink_primary.into(),
                background_color: None,
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(theme.ink_muted.alpha(0.45).into()),
                    wavy: false,
                }),
                strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(theme.ink_muted.into()),
                }),
            });
        } else if let Some(url) = safe_external_url {
            clickable_ranges.push(start..start + len);
            clickable_paths.push(url);
            runs.push(TextRun {
                len,
                font: Font {
                    family: if span.code {
                        FONT_MONO.into()
                    } else {
                        FONT_UI.into()
                    },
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
                },
                color: theme.info.into(),
                background_color: None,
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(theme.info.alpha(0.65).into()),
                    wavy: false,
                }),
                strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(theme.ink_muted.into()),
                }),
            });
        } else {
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
            let color = if span.code {
                theme.code_inline_ink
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
                underline: None,
                strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(theme.prose_muted.into()),
                }),
            });
        }
    }

    if clickable_ranges.is_empty() {
        return div()
            .w_full()
            .min_w_0()
            .child(SelectableText::styled_faded_with_pills(
                SharedString::from(format!("{scope_id}-sel")),
                full,
                runs,
                pills,
                opts.selection,
                opts.tail_fade.as_ref(),
                Some(base_color),
            ))
            .into_any_element();
    }

    let opener = Arc::clone(opener);
    let paths = Arc::new(clickable_paths);
    let interactive_id = SharedString::from(format!("{scope_id}-interactive"));
    div()
        .w_full()
        .min_w_0()
        .child(
            SelectableText::styled_faded_with_pills(
                interactive_id,
                full,
                runs,
                pills,
                opts.selection,
                opts.tail_fade.as_ref(),
                Some(base_color),
            )
            .with_clickable_ranges(clickable_ranges, paths, opener),
        )
        .into_any_element()
}

pub(super) fn render_block_slice(
    scope_id: &str,
    blocks: &[MdBlock],
    theme: StudioTheme,
    prehighlighted: Option<&[Vec<TextRun>]>,
    hl_cursor: &mut usize,
    code_counter: &mut usize,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    render_block_slice_with_color_and_depth(
        scope_id,
        blocks,
        theme,
        theme.prose_ink,
        0,
        prehighlighted,
        hl_cursor,
        code_counter,
        opts,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_block_slice_with_color_and_depth(
    scope_id: &str,
    blocks: &[MdBlock],
    theme: StudioTheme,
    prose_color: gpui::Rgba,
    list_depth: usize,
    prehighlighted: Option<&[Vec<TextRun>]>,
    hl_cursor: &mut usize,
    code_counter: &mut usize,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    let mut container = div().w_full().flex().flex_col();
    let block_count = blocks.len();

    for (bi, block) in blocks.iter().enumerate() {
        let is_last_block = bi + 1 == block_count;
        match block {
            MdBlock::Heading { level, spans } => {
                let (font_size, lh, mt_after, mb, weight) = match level {
                    1 => (
                        TYPE_HEADING,
                        lh_tight(TYPE_HEADING),
                        SPACE_4,
                        SPACE_2,
                        FontWeight::SEMIBOLD,
                    ),
                    2 => (
                        TYPE_HEADING,
                        lh_tight(TYPE_HEADING),
                        SPACE_4,
                        SPACE_1,
                        FontWeight::SEMIBOLD,
                    ),
                    3 => (
                        TYPE_BODY,
                        lh_tight(TYPE_BODY),
                        SPACE_3,
                        SPACE_1,
                        FontWeight::SEMIBOLD,
                    ),
                    _ => (
                        TYPE_COMPACT,
                        lh_tight(TYPE_COMPACT),
                        SPACE_3,
                        SPACE_1,
                        FontWeight::SEMIBOLD,
                    ),
                };
                let mt = if bi > 0 { mt_after } else { SPACE_HALF };
                let (full, runs, pills) =
                    build_inline_spans_runs_with_pills(spans, theme, weight, theme.prose_strong);
                container = container.child(
                    div()
                        .w_full()
                        .pt(px(mt))
                        .pb(px(if *level == 1 {
                            SPACE_1
                        } else if is_last_block {
                            0.0
                        } else {
                            mb
                        }))
                        .when(*level == 1, |h| {
                            h.mb(px(if is_last_block { 0.0 } else { mb }))
                                .border_b_1()
                                .border_color(theme.hairline_faint)
                        })
                        .text_size(px(font_size))
                        .line_height(lh)
                        .text_color(theme.prose_strong)
                        .child(SelectableText::styled_faded_with_pills(
                            SharedString::from(format!("{scope_id}-h-{bi}")),
                            full,
                            runs,
                            pills,
                            opts.selection,
                            opts.tail_fade.as_ref(),
                            Some(theme.prose_strong),
                        )),
                );
            }
            MdBlock::Paragraph(spans) => {
                container = container.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .pb(px(if is_last_block {
                            0.0
                        } else if list_depth > 0 {
                            SPACE_1
                        } else {
                            12.0
                        }))
                        .text_size(px(TYPE_BODY))
                        .line_height(lh_prose(TYPE_BODY))
                        .text_color(prose_color)
                        .child(render_inline_paragraph(
                            &format!("{scope_id}-p-{bi}"),
                            spans,
                            theme,
                            FontWeight::NORMAL,
                            prose_color,
                            opts,
                        )),
                );
            }
            MdBlock::BlockQuote(inner) => {
                let inner_el = render_block_slice_with_color_and_depth(
                    &format!("{scope_id}-bq-{bi}"),
                    inner,
                    theme,
                    theme.prose_muted,
                    list_depth,
                    prehighlighted,
                    hl_cursor,
                    code_counter,
                    opts,
                );
                container = container.child(
                    div()
                        .w_full()
                        .mb(px(if is_last_block { 0.0 } else { 12.0 }))
                        .pl(px(SPACE_3))
                        .pr(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded_r(px(RADIUS_2))
                        .bg(theme.faint.alpha(0.65))
                        .border_l_2()
                        .border_color(theme.prose_muted.alpha(0.55))
                        .child(inner_el),
                );
            }
            MdBlock::CodeBlock {
                lang,
                code,
                unclosed,
            } => {
                let block_key = format!("{scope_id}-code-{}", *code_counter);
                *code_counter += 1;
                let code_runs = prehighlighted
                    .and_then(|arr| arr.get(*hl_cursor))
                    .cloned()
                    .unwrap_or_else(|| compute_highlighted_code_runs(code, lang.as_deref(), theme));
                *hl_cursor += 1;
                container = container.child(
                    render_code_block(
                        block_key,
                        lang.as_deref(),
                        code,
                        *unclosed,
                        theme,
                        code_runs,
                        opts,
                    )
                    .mb(px(if is_last_block { 0.0 } else { 12.0 })),
                );
            }
            MdBlock::List {
                ordered,
                start,
                items,
            } => {
                let item_gap = if list_depth == 0 { SPACE_2 } else { SPACE_1 };
                let indent_px = if list_depth == 0 { SPACE_HALF } else { SPACE_1 };
                let bullet_glyph = match list_depth {
                    0 => "•",
                    1 => "◦",
                    _ => "▪",
                };
                let mut list_col = div()
                    .w_full()
                    .when(list_depth > 0, |l| l.pt(px(SPACE_1)))
                    .mb(px(if is_last_block {
                        0.0
                    } else if list_depth > 0 {
                        SPACE_1
                    } else {
                        12.0
                    }))
                    .flex()
                    .flex_col()
                    .gap(px(item_gap))
                    .pl(px(indent_px));
                for (li, item) in items.iter().enumerate() {
                    let marker: AnyElement = if let Some(checked) = item.task_checked {
                        div()
                            .w(px(13.0))
                            .h(px(13.0))
                            .mt(px(SPACE_1))
                            .rounded(px(RADIUS_2))
                            .border_1()
                            .border_color(if checked {
                                theme.ok
                            } else {
                                theme.grid_intersect
                            })
                            .bg(if checked { theme.ok_well } else { theme.well })
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(checked, |b| {
                                b.child(icon(StudioIcon::Check, ICON_XS, theme.ok))
                            })
                            .into_any_element()
                    } else if *ordered {
                        div()
                            .w(px(22.0))
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_COMPACT))
                            .line_height(lh_prose(TYPE_BODY))
                            .text_color(theme.prose_muted)
                            .child(format!("{}.", start + li as u64))
                            .into_any_element()
                    } else {
                        div()
                            .w(px(14.0))
                            .flex_shrink_0()
                            .text_size(px(TYPE_BODY))
                            .line_height(lh_prose(TYPE_BODY))
                            .text_color(theme.prose_muted)
                            .child(bullet_glyph)
                            .into_any_element()
                    };

                    let body = render_block_slice_with_color_and_depth(
                        &format!("{scope_id}-li-{bi}-{li}"),
                        &item.blocks,
                        theme,
                        prose_color,
                        list_depth + 1,
                        prehighlighted,
                        hl_cursor,
                        code_counter,
                        opts,
                    );

                    list_col = list_col.child(
                        div()
                            .w_full()
                            .flex()
                            .items_start()
                            .gap(px(SPACE_2))
                            .child(marker)
                            .child(div().flex_1().min_w_0().child(body)),
                    );
                }
                container = container.child(list_col);
            }
            MdBlock::Table { headers, rows } => {
                container = container.child(render_table_block(
                    scope_id,
                    bi,
                    headers,
                    rows,
                    is_last_block,
                    theme,
                    opts,
                ));
            }
            MdBlock::Rule => {
                container = container.child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(if is_last_block { 0.0 } else { 6.0 }))
                        .bg(theme.prose_muted.alpha(0.35)),
                );
            }
        }
    }

    container.into_any_element()
}
