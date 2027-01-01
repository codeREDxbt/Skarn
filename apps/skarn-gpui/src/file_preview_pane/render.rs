use std::ops::Range;
use std::sync::Arc;

use gpui::{
    canvas, div, prelude::*, px, uniform_list, AnyElement, Context, FontWeight, Render, StyledText,
    TextRun, Window,
};

use crate::diff_view::{flatten_file_diff, parse_unified_diff, render_diff_rows_only};
use crate::image_preview_window::open_image_preview_window;
use crate::markdown::{render_markdown_blocks, syntax_color, tokenize_code_line, CopyCodeCallback};
use crate::media_preview::{render_binary_or_pdf_card, render_inline_image_surface};
use crate::open_or_focus_editor_window;
use crate::runtime_bridge::{format_file_size_bytes, FilePreviewMode, FilePreviewState};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_2, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3,
    SPACE_4, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{
    context_menu::{open_file_externally, reveal_in_file_explorer},
    icon, ButtonVariant, StudioButton, StudioEmptyState, StudioIcon, ICON_SM,
};

use super::helpers::{pdf_slot_visible, split_leaf_and_dir};
use super::FilePreviewPaneView;

impl FilePreviewPaneView {
    fn render_header(
        &self,
        fp: &FilePreviewState,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (leaf, dir) = split_leaf_and_dir(&fp.rel_path);
        let is_inline = fp.inline_content.is_some();
        let copy_path_val = fp.rel_path.clone();
        let copy_content_val = self.content.clone();
        let open_editor_path = fp.rel_path.clone();
        let copied_path = self.copied_key.as_deref() == Some("path");
        let copied_content = self.copied_key.as_deref() == Some("content");
        let mode = fp.mode;

        div()
            .id("file-preview-header")
            .w_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.grid_major)
            .px(px(SPACE_2))
            .py(px(SPACE_2))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            // Row 1: Back + Leaf filename + dimmed dir + +N/-M badge
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .flex_1()
                            .child(
                                StudioButton::icon_only(
                                    "file-preview-back-btn",
                                    t,
                                    StudioIcon::ArrowLeft,
                                    22.0,
                                    t.ink_secondary,
                                    t.surface_hover,
                                )
                                .tooltip(crate::ui::studio_tooltip(t, "Back to pane"))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| b.close_file_preview(cx));
                                    },
                                )),
                            )
                            .child(icon(StudioIcon::File, ICON_SM, t.ink_muted))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(SPACE_1))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child(leaf.to_string()),
                                    )
                                    .when_some(dir, |el, d| {
                                        el.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child(d.to_string()),
                                        )
                                    }),
                            ),
                    )
                    .when(
                        !is_inline && (fp.additions > 0 || fp.deletions > 0),
                        |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(SPACE_1))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_1))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .child(
                                        div().text_color(t.ok).child(format!("+{}", fp.additions)),
                                    )
                                    .child(
                                        div().text_color(t.err).child(format!("-{}", fp.deletions)),
                                    ),
                            )
                        },
                    ),
            )
            // Row 2: Segmented Preview | Diff toggle + Copy Path + Copy Content + Open in Editor
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .id("file-preview-mode-toggle")
                            .flex()
                            .items_center()
                            .p(px(SPACE_HALF))
                            .rounded(px(RADIUS_SM))
                            .bg(t.well)
                            .border_1()
                            .border_color(t.grid_minor)
                            .child(
                                div()
                                    .id("file-preview-tab-preview")
                                    .h(px(20.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(if mode == FilePreviewMode::Preview {
                                        t.elevated
                                    } else {
                                        t.well.alpha(0.0)
                                    })
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .font_weight(if mode == FilePreviewMode::Preview {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if mode == FilePreviewMode::Preview {
                                        t.ink_bright
                                    } else {
                                        t.ink_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.set_file_preview_mode(FilePreviewMode::Preview, cx);
                                        });
                                    }))
                                    .child("Preview"),
                            )
                            .when(!is_inline, |seg| {
                                seg.child(
                                    div()
                                        .id("file-preview-tab-diff")
                                        .h(px(20.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_2))
                                        .bg(if mode == FilePreviewMode::Diff {
                                            t.elevated
                                        } else {
                                            t.well.alpha(0.0)
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(TYPE_META))
                                        .font_weight(if mode == FilePreviewMode::Diff {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if mode == FilePreviewMode::Diff {
                                            t.ink_bright
                                        } else {
                                            t.ink_muted
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.bridge.update(cx, |b, cx| {
                                                b.set_file_preview_mode(FilePreviewMode::Diff, cx);
                                            });
                                        }))
                                        .child("Diff"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .flex_shrink_0()
                            .child(
                                StudioButton::icon_only(
                                    "file-preview-copy-path",
                                    t,
                                    if copied_path {
                                        StudioIcon::Check
                                    } else {
                                        StudioIcon::Copy
                                    },
                                    22.0,
                                    if copied_path { t.ok } else { t.ink_muted },
                                    t.surface_hover,
                                )
                                .tooltip(crate::ui::studio_tooltip(
                                    t,
                                    if copied_path {
                                        "Path copied"
                                    } else {
                                        "Copy file path"
                                    },
                                ))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_with_feedback(
                                            "path".into(),
                                            copy_path_val.clone(),
                                            "Copied relative path",
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                StudioButton::new(
                                    "file-preview-copy-content",
                                    if copied_content { "Copied" } else { "Copy" },
                                    t,
                                    ButtonVariant::Ghost,
                                    None,
                                    self.content.is_empty(),
                                )
                                .h(px(22.0))
                                .px(px(SPACE_2))
                                .text_size(px(TYPE_BADGE))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_with_feedback(
                                            "content".into(),
                                            copy_content_val.clone(),
                                            "Copied file content",
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .when(!is_inline, |acts| {
                                acts.child(
                                    StudioButton::new(
                                        "file-preview-open-editor",
                                        "Open in Editor",
                                        t,
                                        ButtonVariant::Hairline,
                                        Some(StudioIcon::PopOut),
                                        false,
                                    )
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_BADGE))
                                    .debug_selector(|| "file-preview-open-editor".to_string())
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            let bridge = this.bridge.clone();
                                            bridge.update(cx, |b, cx| {
                                                b.record_editor_handoff(&open_editor_path, cx);
                                            });
                                            open_or_focus_editor_window(bridge, cx);
                                        },
                                    )),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_code_preview(&self, t: StudioTheme) -> AnyElement {
        let count = self.lines.len();
        let lines = self.lines.clone();
        let lang = self.language;
        let added = self.added_lines.clone();

        div()
            .id("file-preview-code-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.well)
            .child(
                uniform_list(
                    "file-preview-code-lines",
                    count,
                    move |range: Range<usize>, _window, _cx| {
                        range
                            .map(|idx| {
                                let line_no = (idx + 1) as u32;
                                let is_added = added.contains(&line_no);
                                let raw = lines[idx].trim_end_matches('\r');
                                let display = if raw.is_empty() { " " } else { raw };
                                let tokens = tokenize_code_line(lang, display);
                                let runs: Vec<TextRun> = if tokens.is_empty() {
                                    vec![TextRun {
                                        len: display.len(),
                                        font: gpui::font(FONT_MONO),
                                        color: t.syn_default.into(),
                                        background_color: None,
                                        underline: None,
                                        strikethrough: None,
                                    }]
                                } else {
                                    tokens
                                        .into_iter()
                                        .map(|(r, kind)| TextRun {
                                            len: r.end.saturating_sub(r.start),
                                            font: gpui::font(FONT_MONO),
                                            color: syntax_color(kind, t).into(),
                                            background_color: None,
                                            underline: None,
                                            strikethrough: None,
                                        })
                                        .collect()
                                };
                                let styled = StyledText::new(display.to_string()).with_runs(runs);
                                div()
                                    .w_full()
                                    .h(px(20.0))
                                    .bg(if is_added { t.diff_add_bg } else { t.well })
                                    .flex()
                                    .items_center()
                                    .overflow_hidden()
                                    .child(
                                        div().w(px(2.0)).h_full().flex_shrink_0().bg(if is_added {
                                            t.ok
                                        } else {
                                            t.well.alpha(0.0)
                                        }),
                                    )
                                    .child(
                                        div()
                                            .w(px(44.0))
                                            .h_full()
                                            .flex_shrink_0()
                                            .pr(px(SPACE_2))
                                            .bg(if is_added {
                                                t.diff_add_gutter
                                            } else {
                                                t.ground
                                            })
                                            .border_r_1()
                                            .border_color(t.grid_minor)
                                            .flex()
                                            .items_center()
                                            .justify_end()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(TYPE_META))
                                            .text_color(if is_added {
                                                t.ok
                                            } else {
                                                t.editor_gutter_ink
                                            })
                                            .child(format!("{line_no}")),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .pl(px(SPACE_3))
                                            .pr(px(SPACE_3))
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_UI))
                                            .overflow_hidden()
                                            .child(styled),
                                    )
                            })
                            .collect()
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }

    fn render_markdown_preview(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity().clone();
        let on_copy: CopyCodeCallback = Arc::new(move |key, code, _, cx| {
            entity.update(cx, |view, cx| {
                view.copy_with_feedback(key, code, "Copied code block", cx);
            });
        });
        div()
            .id("file-preview-md-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .bg(t.ground)
            .px(px(SPACE_4))
            .py(px(SPACE_3))
            .child(render_markdown_blocks(
                "file-preview-md",
                &self.md_blocks,
                t,
                self.copied_key.as_deref(),
                &on_copy,
            ))
            .into_any_element()
    }
}

impl Render for FilePreviewPaneView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, preview, diff_rows, show_pdf_slot) = self.bridge.read_with(cx, |b, _| {
            let preview = b.file_preview.clone();
            let rows = preview
                .as_ref()
                .filter(|fp| fp.inline_content.is_none())
                .and_then(|fp| b.diff_for(&fp.rel_path, fp.staged))
                .map(|d| {
                    if !d.file_diff.is_empty() || d.file_diff.truncated {
                        flatten_file_diff(&d.file_diff)
                    } else {
                        parse_unified_diff(&d.fallback_unified)
                    }
                })
                .unwrap_or_default();
            (b.theme(), preview, rows, pdf_slot_visible(b))
        });

        let Some(fp) = preview else {
            return div()
                .size_full()
                .child(StudioEmptyState::render(
                    t,
                    StudioIcon::File,
                    "No file selected",
                    "Click any edited file pill or choose Open in Preview to inspect it here.",
                    None,
                ))
                .into_any_element();
        };

        let header = self.render_header(&fp, t, cx);
        let body = match fp.mode {
            FilePreviewMode::Diff => render_diff_rows_only("file-preview-diff", diff_rows, t),
            FilePreviewMode::Preview => {
                if let Some((abs_path, data)) = self.image_preview.clone() {
                    let bridge_for_pop = self.bridge.clone();
                    let pop_data = data.to_preview_data();
                    render_inline_image_surface("file-preview", &data, abs_path, t, move |_, cx| {
                        open_image_preview_window(pop_data.clone(), bridge_for_pop.clone(), cx);
                    })
                } else if self.image_loading {
                    div()
                        .id("file-preview-image-loading")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .bg(t.well)
                        .child(StudioEmptyState::render(
                            t,
                            StudioIcon::Image,
                            "Loading image…",
                            fp.rel_path.clone(),
                            None,
                        ))
                        .into_any_element()
                } else if let Some(meta) = self.pdf_meta.clone() {
                    let abs_for_slot = meta.abs_path.clone();
                    let abs_for_reveal = meta.abs_path.clone();
                    let abs_for_ext = meta.abs_path.clone();
                    let weak_self = cx.entity().downgrade();
                    let pdf_area = if show_pdf_slot
                        && cfg!(all(windows, not(test)))
                        && self.pdf_init_error.is_none()
                    {
                        let slot_probe = canvas(
                            move |bounds, window, cx| {
                                let x = f32::from(bounds.origin.x);
                                let y = f32::from(bounds.origin.y);
                                let w = f32::from(bounds.size.width);
                                let h = f32::from(bounds.size.height);
                                if w > 40.0 && h > 40.0 {
                                    let path = abs_for_slot.clone();
                                    let _ = weak_self.update(cx, |this, _| {
                                        this.ensure_pdf_host_for_slot(&path, (x, y, w, h), window);
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full();
                        div()
                            .id("file-preview-pdf-host")
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .bg(t.well)
                            .child(slot_probe)
                            .into_any_element()
                    } else {
                        let subtitle = self.pdf_init_error.clone();
                        render_binary_or_pdf_card(
                            "file-preview-pdf",
                            meta.file_name.clone(),
                            &meta.file_type,
                            meta.size_bytes,
                            Some(meta.abs_path.clone()),
                            subtitle,
                            t,
                        )
                    };
                    let footer = div()
                        .w_full()
                        .flex_shrink_0()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .border_t_1()
                        .border_color(t.grid_minor)
                        .bg(t.surface)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_muted)
                                .child(format!(
                                    "PDF · {}",
                                    format_file_size_bytes(meta.size_bytes)
                                )),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(
                                    StudioButton::new(
                                        "file-preview-pdf-reveal",
                                        "Reveal",
                                        t,
                                        ButtonVariant::Ghost,
                                        Some(StudioIcon::Folder),
                                        false,
                                    )
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_BADGE))
                                    .on_click(
                                        move |_, _, _| {
                                            reveal_in_file_explorer(&abs_for_reveal);
                                        },
                                    ),
                                )
                                .child(
                                    StudioButton::new(
                                        "file-preview-pdf-external",
                                        "Open externally",
                                        t,
                                        ButtonVariant::Hairline,
                                        Some(StudioIcon::PopOut),
                                        false,
                                    )
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_BADGE))
                                    .on_click(
                                        move |_, _, _| {
                                            open_file_externally(&abs_for_ext);
                                        },
                                    ),
                                ),
                        );
                    div()
                        .id("file-preview-pdf-root")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .bg(t.well)
                        .child(pdf_area)
                        .child(footer)
                        .into_any_element()
                } else if let Some(meta) = self.binary_meta.clone() {
                    render_binary_or_pdf_card(
                        "file-preview-binary",
                        meta.file_name,
                        &meta.file_type,
                        meta.size_bytes,
                        Some(meta.abs_path),
                        None,
                        t,
                    )
                } else if let Some(err) = self.load_error.clone() {
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(StudioEmptyState::render(
                            t,
                            StudioIcon::Warning,
                            "Preview unavailable",
                            err,
                            None,
                        ))
                        .into_any_element()
                } else if self.is_markdown {
                    self.render_markdown_preview(t, cx)
                } else {
                    self.render_code_preview(t)
                }
            }
        };

        div()
            .id("file-preview-pane")
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(t.well)
            .child(header)
            .child(body)
            .into_any_element()
    }
}
