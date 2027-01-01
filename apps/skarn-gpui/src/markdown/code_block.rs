use std::sync::Arc;

use gpui::{div, prelude::*, px, Div, SharedString, TextRun};

use crate::theme::{
    lh_ui, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF,
    TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::icons::{icon, StudioIcon};
use crate::ui::{ICON_SM, ICON_XS};

use super::parser::is_shell_language;
use super::render_blocks::MarkdownRenderOptions;
use super::selectable::SelectableText;

pub(super) fn render_code_block(
    block_key: String,
    lang: Option<&str>,
    code: &str,
    unclosed: bool,
    theme: StudioTheme,
    code_runs: Vec<TextRun>,
    opts: &MarkdownRenderOptions<'_>,
) -> Div {
    let highlighted = SelectableText::styled_faded(
        SharedString::from(format!("code-text-{block_key}")),
        code.to_string(),
        code_runs,
        opts.selection,
        opts.tail_fade.as_ref(),
        theme.prose_ink,
    );

    let is_copied = opts.copied_key == Some(block_key.as_str());
    let is_wrapped = opts
        .wrapped_keys
        .is_some_and(|set| set.contains(&block_key));
    let is_shell = is_shell_language(lang);
    let lang_label = lang.filter(|s| !s.is_empty()).unwrap_or("text").to_string();
    let copy_key = block_key.clone();
    let copy_text = code.to_string();
    let copy_cb = Arc::clone(opts.on_copy_code);
    let run_cb = opts.on_run_code.cloned().filter(|_| is_shell && !unclosed);
    let run_text = code.to_string();
    let wrap_cb = opts.on_toggle_wrap.cloned();
    let wrap_key = block_key.clone();
    let menu_cb = opts.on_code_context_menu.cloned();
    let menu_lang = lang.map(str::to_string);
    let menu_code = code.to_string();

    let mut body = div()
        .id(SharedString::from(format!("code-scroll-{block_key}")))
        .w_full()
        .min_w_0()
        .px(px(SPACE_3))
        .py(px(SPACE_3))
        .bg(theme.code_block_bg)
        .font_family(FONT_MONO)
        .text_size(px(TYPE_UI))
        .line_height(lh_ui(TYPE_UI))
        .child(highlighted);
    if !is_wrapped {
        body = body
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .on_scroll(|_, _, cx| cx.stop_propagation());
    }

    div()
        .w_full()
        .min_w_0()
        .rounded(px(RADIUS_SM))
        .bg(theme.elevated)
        .border_1()
        .border_color(if unclosed {
            theme.pyrite.alpha(0.5)
        } else {
            theme.grid_minor
        })
        .overflow_hidden()
        .flex()
        .flex_col()
        .when_some(menu_cb, |el, cb| {
            el.on_mouse_down(gpui::MouseButton::Right, move |ev, window, cx| {
                cx.stop_propagation();
                cb(
                    menu_lang.clone(),
                    menu_code.to_string(),
                    ev.position,
                    window,
                    cx,
                );
            })
        })
        // Language header strip + compact borderless actions (Run / Wrap / Copy)
        .child(
            div()
                .h(px(30.0))
                .w_full()
                .min_w_0()
                .px(px(SPACE_3))
                .bg(theme.surface)
                .border_b_1()
                .border_color(theme.grid_minor)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_META))
                                .text_color(theme.prose_muted)
                                .child(lang_label),
                        )
                        .when(unclosed, |row| {
                            row.child(
                                div()
                                    .px(px(SPACE_1))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_2))
                                    .bg(theme.tint_accent)
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(theme.pyrite)
                                    .child("streaming"),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_HALF))
                        .when_some(run_cb, |actions, cb| {
                            actions.child(
                                div()
                                    .id(SharedString::from(format!("run-code-{block_key}")))
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .text_size(px(TYPE_META))
                                    .text_color(theme.pyrite)
                                    .on_click(move |_, window, cx| {
                                        cb(run_text.clone(), window, cx);
                                    })
                                    .child(icon(StudioIcon::Play, ICON_XS, theme.pyrite))
                                    .child("Run"),
                            )
                        })
                        .when_some(wrap_cb, |actions, cb| {
                            actions.child(
                                div()
                                    .id(SharedString::from(format!("wrap-code-{block_key}")))
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .when(is_wrapped, |b| b.bg(theme.surface_active))
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .text_color(if is_wrapped {
                                        theme.ink_bright
                                    } else {
                                        theme.ink_secondary
                                    })
                                    .on_click(move |_, window, cx| {
                                        cb(wrap_key.clone(), window, cx);
                                    })
                                    .child(if is_wrapped { "No wrap" } else { "Wrap" }),
                            )
                        })
                        .child(
                            div()
                                .id(SharedString::from(format!("copy-code-{block_key}")))
                                .h(px(22.0))
                                .px(px(SPACE_2))
                                .rounded(px(RADIUS_2))
                                .hover(|s| s.bg(theme.surface_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .text_size(px(TYPE_META))
                                .text_color(if is_copied {
                                    theme.ok
                                } else {
                                    theme.ink_secondary
                                })
                                .on_click(move |_, window, cx| {
                                    copy_cb(copy_key.clone(), copy_text.clone(), window, cx);
                                })
                                .child(icon(
                                    if is_copied {
                                        StudioIcon::Check
                                    } else {
                                        StudioIcon::Copy
                                    },
                                    ICON_SM,
                                    if is_copied {
                                        theme.ok
                                    } else {
                                        theme.ink_secondary
                                    },
                                ))
                                .child(if is_copied { "Copied" } else { "Copy" }),
                        ),
                ),
        )
        // Code body
        .child(body)
}
