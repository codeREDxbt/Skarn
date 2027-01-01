use std::ops::Range;

use gpui::{
    div, prelude::*, px, uniform_list, App, Context, FocusHandle, Focusable, FontWeight, Render,
    SharedString, Window,
};

use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_SM, SPACE_2, SPACE_3, TYPE_BADGE, TYPE_UI,
};
use crate::ui::{icon, StudioEmptyState, StudioIcon, StudioKeycap, StudioModal, ICON_MD, ICON_SM};

use super::CommandPaletteModal;

impl Focusable for CommandPaletteModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CommandPaletteModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t: StudioTheme = self.bridge.read(cx).theme();
        let items = self.filtered_items(cx);
        let items_len = items.len();
        let selected_idx = self.selected_idx.min(items_len.saturating_sub(1));
        let bridge_for_backdrop = self.bridge.clone();
        let dismiss_for_backdrop = self.on_dismiss.clone();

        let body = div()
            .id("command-palette-body")
            .key_context("CommandPaletteModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_accept))
            .on_action(cx.listener(Self::on_cancel))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(SPACE_3))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(StudioIcon::Search, ICON_MD, t.pyrite))
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(
                        div()
                            .id("command-palette-esc-btn")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .rounded(px(crate::theme::RADIUS_1))
                            .hover(|s| s.opacity(0.85))
                            .active(|s| s.opacity(0.7))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_and_restore(window, cx);
                            }))
                            .child(StudioKeycap::render(t, "ESC")),
                    ),
            )
            .child(if items.is_empty() {
                div().flex_1().child(StudioEmptyState::render(
                    t,
                    StudioIcon::Search,
                    "No matching commands",
                    "Try a session title, file name, theme, panel, or workflow.",
                    None,
                ))
            } else {
                let count = items.len();
                div().flex_1().min_h_0().p(px(SPACE_2)).child(
                    uniform_list(
                        "command-palette-results",
                        count,
                        cx.processor(move |_this, range: Range<usize>, _window, _cx| {
                            range
                                .map(|idx| {
                                    let item = &items[idx];
                                    let is_selected = idx == selected_idx;
                                    let action = item.action.clone();
                                    let cat_label = item.category.label();
                                    let ic = item.category.icon();
                                    div()
                                        .id(("command-palette-row", idx))
                                        .w_full()
                                        .h(px(34.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(if is_selected {
                                            t.surface_active
                                        } else {
                                            t.surface_floating
                                        })
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .on_click(_cx.listener(move |this, _, window, cx| {
                                            this.execute_action(action.clone(), window, cx);
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_2))
                                                .min_w_0()
                                                .flex_1()
                                                .child(icon(
                                                    ic,
                                                    ICON_MD,
                                                    if is_selected || item.active {
                                                        t.pyrite
                                                    } else {
                                                        t.ink_muted
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(TYPE_UI))
                                                        .font_weight(if is_selected {
                                                            FontWeight::MEDIUM
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .text_color(if is_selected {
                                                            t.ink_bright
                                                        } else {
                                                            t.ink_primary
                                                        })
                                                        .child(item.title.clone()),
                                                )
                                                .when_some(item.subtitle.clone(), |row, sub| {
                                                    row.child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .font_family(FONT_MONO)
                                                            .text_size(px(TYPE_BADGE))
                                                            .text_color(t.ink_muted)
                                                            .child(sub),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_2))
                                                .flex_shrink_0()
                                                .when(item.active, |el| {
                                                    el.child(icon(
                                                        StudioIcon::Check,
                                                        ICON_SM,
                                                        t.pyrite,
                                                    ))
                                                })
                                                .when_some(item.shortcut, |el, sc| {
                                                    el.child(
                                                        StudioKeycap::render(t, sc)
                                                            .text_color(t.ink_secondary),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(t.ink_muted)
                                                        .child(SharedString::from(cat_label)),
                                                ),
                                        )
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&self.scroll_handle)
                    .size_full(),
                )
            })
            .child(
                div()
                    .h(px(26.0))
                    .px(px(SPACE_3))
                    .border_t_1()
                    .border_color(t.grid_minor)
                    .bg(t.surface)
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(TYPE_BADGE))
                    .text_color(t.ink_muted)
                    .child("↑↓ navigate · Enter run · Esc close")
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .child(format!(
                                "{} {}",
                                items_len,
                                if items_len == 1 { "result" } else { "results" }
                            )),
                    ),
            )
            .into_any_element();

        StudioModal::render(
            "command-palette-modal",
            t,
            600.0,
            440.0,
            body,
            move |_, w, cx| {
                bridge_for_backdrop.update(cx, |b, cx| b.close_command_palette(cx));
                if let Some(cb) = &dismiss_for_backdrop {
                    cb(w, cx);
                }
            },
        )
    }
}
