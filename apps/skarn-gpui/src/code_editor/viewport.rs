//! Virtualized GPUI viewport element, shaped-line layout cache, and syntax runs.

use std::collections::HashMap;

use gpui::{
    fill, point, px, size, App, Bounds, Element, ElementId, ElementInputHandler, Entity, Font,
    FontStyle, FontWeight, GlobalElementId, LayoutId, PaintQuad, Pixels, ShapedLine, Style,
    TextAlign, TextRun, Window,
};
use skarn_protocol::DiagnosticSeverity;

use crate::markdown::{syntax_color, tokenize_code_line, SyntaxKind};
use crate::theme::{tabular_nums, StudioTheme, FONT_MONO};

use super::{
    CodeEditorView, EDITOR_FONT_SIZE_PX, EDITOR_GUTTER_WIDTH_PX, EDITOR_LINE_HEIGHT_PX,
    EDITOR_PAD_LEFT_PX, EDITOR_PAD_TOP_PX,
};

/// Shared shaped-line layout cache stored on `CodeEditorView` during `paint`.
#[derive(Default)]
pub(super) struct PaintLayoutCache {
    pub(super) bounds: Option<Bounds<Pixels>>,
    pub(super) visible_lines: usize,
    pub(super) scroll_top_line: usize,
    pub(super) line_height: Pixels,
    pub(super) shaped_lines: Vec<(usize, ShapedLine)>,
}

pub(super) struct EditorViewportElement {
    pub(super) editor: Entity<CodeEditorView>,
}

pub(super) struct EditorPrepaint {
    line_height: Pixels,
    visible_lines: usize,
    scroll_top_line: usize,
    active_row_quad: Option<PaintQuad>,
    gutter_divider: PaintQuad,
    gutter_bg: PaintQuad,
    diag_markers: Vec<PaintQuad>,
    selection_quads: Vec<PaintQuad>,
    cursor_quad: Option<PaintQuad>,
    gutter_lines: Vec<(usize, ShapedLine)>,
    code_lines: Vec<(usize, ShapedLine)>,
}

impl Element for EditorViewportElement {
    type RequestLayoutState = ();
    type PrepaintState = EditorPrepaint;

    fn id(&self) -> Option<ElementId> {
        Some("code-editor-viewport-el".into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = gpui::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let line_height = px(EDITOR_LINE_HEIGHT_PX);
        let font_size = px(EDITOR_FONT_SIZE_PX);
        let viewport_h =
            (f32::from(bounds.size.height) - EDITOR_PAD_TOP_PX).max(EDITOR_LINE_HEIGHT_PX);
        let visible_lines = ((viewport_h / EDITOR_LINE_HEIGHT_PX).ceil() as usize).max(1);

        let (theme, is_focused, snapshot) = {
            let view = self.editor.read(cx);
            let t = view.bridge.read(cx).theme();
            let is_focused = view.focus_handle.is_focused(window);
            let snap = view.active_doc().map(|d| {
                let diag_map: HashMap<usize, DiagnosticSeverity> = view
                    .bridge
                    .read(cx)
                    .diagnostics_for_path(&d.path)
                    .into_iter()
                    .fold(HashMap::new(), |mut acc, diag| {
                        let line = diag.line as usize;
                        let entry = acc.entry(line).or_insert(diag.severity);
                        if diag.severity == DiagnosticSeverity::Error {
                            *entry = DiagnosticSeverity::Error;
                        }
                        acc
                    });
                let total_lines = d.buffer.line_count().max(1);
                let top = d.scroll_top_line.min(total_lines.saturating_sub(1));
                let end = (top + visible_lines).min(total_lines);
                let lines: Vec<(usize, String)> = (top..end)
                    .map(|idx| (idx, d.buffer.line(idx).unwrap_or_default()))
                    .collect();
                (
                    d.language.clone(),
                    d.cursor,
                    d.selection_ordered(),
                    d.has_selection(),
                    top,
                    lines,
                    diag_map,
                )
            });
            (t, is_focused, snap)
        };

        let gutter_bg = fill(
            Bounds::new(
                bounds.origin,
                size(px(EDITOR_GUTTER_WIDTH_PX), bounds.size.height),
            ),
            theme.ground,
        );
        let gutter_divider = fill(
            Bounds::new(
                point(bounds.left() + px(EDITOR_GUTTER_WIDTH_PX), bounds.top()),
                size(px(1.0), bounds.size.height),
            ),
            theme.grid_minor,
        );

        let mut active_row_quad = None;
        let mut diag_markers = Vec::new();
        let mut selection_quads = Vec::new();
        let mut cursor_quad = None;
        let mut gutter_lines = Vec::new();
        let mut code_lines = Vec::new();
        let mut scroll_top_line = 0usize;

        if let Some((lang, cursor, (sel_a, sel_b), has_sel, top, lines, diag_map)) = snapshot {
            scroll_top_line = top;
            let text_sys = window.text_system();

            for (row_idx, (line_idx, line_text)) in lines.into_iter().enumerate() {
                let y =
                    bounds.top() + px(EDITOR_PAD_TOP_PX + (row_idx as f32) * EDITOR_LINE_HEIGHT_PX);
                let is_active = line_idx == cursor.line;

                if is_active {
                    active_row_quad = Some(fill(
                        Bounds::new(
                            point(bounds.left() + px(EDITOR_GUTTER_WIDTH_PX + 1.0), y),
                            size(
                                (bounds.size.width - px(EDITOR_GUTTER_WIDTH_PX + 1.0)).max(px(0.0)),
                                line_height,
                            ),
                        ),
                        theme.editor_active_line,
                    ));
                }

                // Inline LSP diagnostic gutter marker (2px mineral bar)
                if let Some(&sev) = diag_map.get(&line_idx) {
                    let color = match sev {
                        DiagnosticSeverity::Error => theme.err,
                        DiagnosticSeverity::Warning => theme.warn,
                        _ => theme.info,
                    };
                    diag_markers.push(fill(
                        Bounds::new(
                            point(bounds.left() + px(2.0), y + px(2.0)),
                            size(px(2.5), line_height - px(4.0)),
                        ),
                        color,
                    ));
                }

                // Right-aligned CommitMono line number gutter
                let num_str = format!("{:>5}", line_idx + 1);
                let num_run = TextRun {
                    len: num_str.len(),
                    font: Font {
                        family: FONT_MONO.into(),
                        features: tabular_nums(),
                        weight: if is_active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        },
                        ..Default::default()
                    },
                    color: if is_active {
                        theme.editor_gutter_active.into()
                    } else {
                        theme.editor_gutter_ink.into()
                    },
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped_num = text_sys.shape_line(num_str.into(), px(11.5), &[num_run], None);
                gutter_lines.push((line_idx, shaped_num));

                // Syntax-highlighted code line reusing `markdown.rs` tokenizer
                let runs = build_syntax_runs(&lang, &line_text, theme);
                let shaped_code =
                    text_sys.shape_line(line_text.clone().into(), font_size, &runs, None);

                let code_x = bounds.left() + px(EDITOR_GUTTER_WIDTH_PX + EDITOR_PAD_LEFT_PX);

                // Selection highlight on this line
                if has_sel && line_idx >= sel_a.line && line_idx <= sel_b.line {
                    let line_chars = line_text.chars().count();
                    let start_col = if line_idx == sel_a.line {
                        sel_a.col.min(line_chars)
                    } else {
                        0
                    };
                    let end_col = if line_idx == sel_b.line {
                        sel_b.col.min(line_chars)
                    } else {
                        line_chars
                    };
                    let sb = char_to_byte(&line_text, start_col);
                    let eb = char_to_byte(&line_text, end_col);
                    let sx = code_x + shaped_code.x_for_index(sb);
                    let ex = if line_idx < sel_b.line {
                        (code_x + shaped_code.x_for_index(eb) + px(6.0)).max(sx + px(6.0))
                    } else {
                        code_x + shaped_code.x_for_index(eb)
                    };
                    if ex > sx {
                        selection_quads.push(fill(
                            Bounds::from_corners(point(sx, y), point(ex, y + line_height)),
                            theme.editor_selection,
                        ));
                    }
                }

                // Caret quad on active line when focused
                if is_active && is_focused {
                    let cb = char_to_byte(&line_text, cursor.col);
                    let cx_pos = code_x + shaped_code.x_for_index(cb);
                    cursor_quad = Some(fill(
                        Bounds::new(
                            point(cx_pos, y + px(1.5)),
                            size(px(1.5), line_height - px(3.0)),
                        ),
                        theme.pyrite,
                    ));
                }

                code_lines.push((line_idx, shaped_code));
            }
        }

        EditorPrepaint {
            line_height,
            visible_lines,
            scroll_top_line,
            active_row_quad,
            gutter_divider,
            gutter_bg,
            diag_markers,
            selection_quads,
            cursor_quad,
            gutter_lines,
            code_lines,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.editor.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        window.paint_quad(prepaint.gutter_bg.clone());
        if let Some(active) = prepaint.active_row_quad.take() {
            window.paint_quad(active);
        }
        window.paint_quad(prepaint.gutter_divider.clone());
        for marker in prepaint.diag_markers.drain(..) {
            window.paint_quad(marker);
        }
        for sel in prepaint.selection_quads.drain(..) {
            window.paint_quad(sel);
        }

        let lh = prepaint.line_height;
        for (row_idx, (_, num)) in prepaint.gutter_lines.iter().enumerate() {
            let y = bounds.top() + px(EDITOR_PAD_TOP_PX + (row_idx as f32) * EDITOR_LINE_HEIGHT_PX);
            let _ = num.paint(
                point(bounds.left() + px(8.0), y + px(1.0)),
                lh,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        for (row_idx, (_, line)) in prepaint.code_lines.iter().enumerate() {
            let y = bounds.top() + px(EDITOR_PAD_TOP_PX + (row_idx as f32) * EDITOR_LINE_HEIGHT_PX);
            let _ = line.paint(
                point(
                    bounds.left() + px(EDITOR_GUTTER_WIDTH_PX + EDITOR_PAD_LEFT_PX),
                    y,
                ),
                lh,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        if let Some(cur) = prepaint.cursor_quad.take() {
            window.paint_quad(cur);
        }

        let shaped_lines = std::mem::take(&mut prepaint.code_lines);
        let vis = prepaint.visible_lines;
        let top = prepaint.scroll_top_line;
        self.editor.update(cx, |view, _| {
            view.layout_cache = PaintLayoutCache {
                bounds: Some(bounds),
                visible_lines: vis,
                scroll_top_line: top,
                line_height: lh,
                shaped_lines,
            };
        });
    }
}

fn char_to_byte(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(b, _)| b)
}

fn build_syntax_runs(lang: &str, line: &str, theme: StudioTheme) -> Vec<TextRun> {
    if line.is_empty() {
        return Vec::new();
    }
    let mut runs = Vec::new();
    for (range, kind) in tokenize_code_line(Some(lang), line) {
        let len = range.end.saturating_sub(range.start);
        if len == 0 {
            continue;
        }
        runs.push(TextRun {
            len,
            font: Font {
                family: FONT_MONO.into(),
                weight: if kind == SyntaxKind::Keyword {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                },
                style: if kind == SyntaxKind::Comment {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            },
            color: syntax_color(kind, theme).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    runs
}
