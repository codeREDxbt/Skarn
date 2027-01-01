use gpui::{
    canvas, div, prelude::*, px, App, Context, ElementId, FocusHandle, Focusable, FontStyle,
    FontWeight, MouseButton, Render, SharedString, Window,
};

use crate::runtime_bridge::TerminalSessionBuffer;
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_SM, SPACE_1, SPACE_2, SPACE_HALF,
    TYPE_BADGE, TYPE_META,
};
use crate::ui::{icon, ButtonVariant, StudioButton, StudioEmptyState, StudioIcon, ICON_SM};

use super::{
    build_terminal_row_runs, compute_terminal_grid, format_terminal_tab_title, TerminalPaneView,
    TERM_CELL_HEIGHT_PX, TERM_CELL_WIDTH_PX, TERM_FONT_SIZE_PX, TERM_PAD_X_PX, TERM_PAD_Y_PX,
};

impl TerminalPaneView {
    fn render_tab_bar(
        &self,
        tabs: &[(String, String, Option<i32>)],
        active_id: Option<&str>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .h(px(28.0))
            .w_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.grid_minor)
            .px(px(SPACE_2))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .child(
                div()
                    .id("terminal-tabs-strip")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .overflow_x_scroll()
                    .children(
                        tabs.iter()
                            .enumerate()
                            .map(|(ix, (tid, title, exit_code))| {
                                let is_active = active_id == Some(tid.as_str());
                                let select_id = tid.clone();
                                let close_id = tid.clone();
                                let short_title = format_terminal_tab_title(title);
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "term-tab-{ix}"
                                    ))))
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if is_active {
                                        t.elevated
                                    } else {
                                        t.surface.alpha(0.0)
                                    })
                                    .border_1()
                                    .border_color(if is_active {
                                        t.grid_minor
                                    } else {
                                        t.surface.alpha(0.0)
                                    })
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.select_terminal(select_id.clone(), cx)
                                        });
                                        this.focus(window, cx);
                                    }))
                                    .child(icon(
                                        StudioIcon::Terminal,
                                        ICON_SM,
                                        if is_active { t.pyrite } else { t.ink_muted },
                                    ))
                                    .child(
                                        div()
                                            .max_w(px(140.0))
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .text_color(if is_active {
                                                t.ink_bright
                                            } else {
                                                t.ink_secondary
                                            })
                                            .child(short_title),
                                    )
                                    .when_some(*exit_code, |el, code| {
                                        el.child(
                                            div()
                                                .px(px(SPACE_1))
                                                .rounded(px(RADIUS_1))
                                                .bg(if code == 0 { t.ok_well } else { t.err_well })
                                                .font_family(FONT_MONO)
                                                .font_features(tabular_nums())
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(if code == 0 { t.ok } else { t.err })
                                                .child(format!("exit {code}")),
                                        )
                                    })
                                    .child(
                                        StudioButton::icon_only(
                                            ElementId::Name(SharedString::from(format!(
                                                "term-tab-close-{ix}"
                                            ))),
                                            t,
                                            StudioIcon::Close,
                                            20.0,
                                            t.ink_muted,
                                            t.surface_active,
                                        )
                                        .tooltip(crate::ui::studio_tooltip(t, "Close terminal"))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.bridge.update(cx, |b, cx| {
                                                    b.close_terminal(&close_id, cx)
                                                });
                                            }),
                                        ),
                                    )
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_HALF))
                    .flex_shrink_0()
                    .when(active_id.is_some(), |acts| {
                        acts.child(
                            StudioButton::icon_only(
                                "terminal-clear-btn",
                                t,
                                StudioIcon::Eraser,
                                20.0,
                                t.ink_muted,
                                t.surface_hover,
                            )
                            .tooltip(crate::ui::studio_tooltip(t, "Clear terminal screen"))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.clear_active_terminal(cx);
                                    this.focus(window, cx);
                                },
                            )),
                        )
                        .child(
                            StudioButton::icon_only(
                                "terminal-restart-btn",
                                t,
                                StudioIcon::Refresh,
                                20.0,
                                t.ink_muted,
                                t.surface_hover,
                            )
                            .tooltip(crate::ui::studio_tooltip(t, "Restart terminal"))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.restart_active_terminal(cx);
                                    this.focus(window, cx);
                                },
                            )),
                        )
                    })
                    .when(!self.hide_new_button, |acts| {
                        acts.child(
                            StudioButton::new(
                                "terminal-new-btn",
                                "New",
                                t,
                                ButtonVariant::Ghost,
                                Some(StudioIcon::Plus),
                                false,
                            )
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    let (cols, rows) = this.bridge.read_with(cx, |b, _| {
                                        (b.last_terminal_cols, b.last_terminal_rows)
                                    });
                                    this.bridge
                                        .update(cx, |b, cx| b.create_terminal(cols, rows, cx));
                                    this.focus(window, cx);
                                },
                            )),
                        )
                    }),
            )
    }

    fn render_grid(
        &self,
        term: &TerminalSessionBuffer,
        focused: bool,
        t: StudioTheme,
    ) -> impl IntoElement {
        let palette = t.ansi_palette();
        let screen = term.parser.screen();
        let (rows_nz, cols_nz) = screen.size();
        let rows = rows_nz.get();
        let cols = cols_nz.get();
        let show_cursor = focused && !screen.hide_cursor() && term.scroll_offset == 0;
        let (cursor_row, cursor_col) = screen.cursor_position();

        let rendered_rows: Vec<_> = (0..rows)
            .map(|row| {
                let c_col = (show_cursor && row == cursor_row).then_some(cursor_col);
                let runs = build_terminal_row_runs(screen, row, cols, c_col, t, &palette);
                div()
                    .w_full()
                    .h(px(TERM_CELL_HEIGHT_PX))
                    .flex()
                    .flex_row()
                    .items_center()
                    .children(runs.into_iter().map(|run| {
                        let mut el = div()
                            .font_family(FONT_MONO)
                            .text_size(px(TERM_FONT_SIZE_PX))
                            .line_height(px(TERM_CELL_HEIGHT_PX))
                            .text_color(run.fg)
                            .whitespace_nowrap()
                            .when_some(run.bg, |d, bg| d.bg(bg))
                            .when(run.bold, |d| d.font_weight(FontWeight::BOLD))
                            .when(run.italic, |d| d.italic())
                            .when(run.underline, |d| d.underline())
                            .child(run.text);
                        if run.italic {
                            let _ = FontStyle::Italic;
                        }
                        el = el.flex_shrink_0();
                        el
                    }))
            })
            .collect();

        div()
            .id("terminal-grid-viewport")
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.well)
            .px(px(TERM_PAD_X_PX))
            .py(px(TERM_PAD_Y_PX))
            .overflow_hidden()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .children(rendered_rows)
    }
}

impl Focusable for TerminalPaneView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        let (t, tabs, active_id, has_workspace) = self.bridge.read_with(cx, |b, _| {
            let tabs: Vec<(String, String, Option<i32>)> = b
                .terminals
                .iter()
                .map(|term| (term.terminal_id.clone(), term.title.clone(), term.exit_code))
                .collect();
            (
                b.theme(),
                tabs,
                b.active_terminal_id.clone(),
                b.workspace_root().is_some(),
            )
        });

        let weak_for_resize = cx.entity().downgrade();
        let active_term_id = active_id.clone();
        let resize_probe = canvas(
            move |bounds, _, cx| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                if w > 10.0 && h > 10.0 {
                    let _ = weak_for_resize.update(cx, |this, cx| {
                        let (prev_w, prev_h) = this.last_viewport_px;
                        if (w - prev_w).abs() < 2.0 && (h - prev_h).abs() < 2.0 {
                            return;
                        }
                        this.last_viewport_px = (w, h);
                        let (cols, rows) =
                            compute_terminal_grid(w, h, TERM_CELL_WIDTH_PX, TERM_CELL_HEIGHT_PX);
                        this.bridge.update(cx, |b, _| {
                            b.last_terminal_cols = cols;
                            b.last_terminal_rows = rows;
                            if let Some(tid) = active_term_id.as_deref() {
                                b.resize_terminal(tid, cols, rows);
                            }
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full();

        let body = self.bridge.read_with(cx, |b, _| {
            let active_term = active_id
                .as_deref()
                .and_then(|id| b.terminals.iter().find(|term| term.terminal_id == id))
                .or_else(|| b.terminals.first());
            active_term.map(|term| self.render_grid(term, focused, t).into_any_element())
        });

        div()
            .id("terminal-pane-root")
            .key_context("TerminalPane")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_new_tab))
            .on_action(cx.listener(Self::on_close_tab))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus(window, cx);
                }),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_context_menu))
            .size_full()
            .bg(t.well)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.render_tab_bar(&tabs, active_id.as_deref(), t, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(resize_probe)
                    .child(body.unwrap_or_else(|| {
                        let empty_msg = if has_workspace {
                            "Launch a shell session in the active workspace."
                        } else {
                            "Launch a shell session in your home directory (~)."
                        };
                        StudioEmptyState::render(
                            t,
                            StudioIcon::Terminal,
                            "No terminal open",
                            empty_msg,
                            Some(
                                StudioButton::new(
                                    "terminal-empty-launch-btn",
                                    "New Terminal",
                                    t,
                                    ButtonVariant::Hairline,
                                    Some(StudioIcon::Plus),
                                    false,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ensure_initial_terminal(cx);
                                    this.focus(window, cx);
                                }))
                                .into_any_element(),
                            ),
                        )
                        .into_any_element()
                    })),
            )
            .when_some(self.context_menu.clone(), |el, menu| el.child(menu))
    }
}
