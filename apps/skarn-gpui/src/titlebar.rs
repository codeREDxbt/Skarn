//! Studio v3 frameless 40px 3-zone custom Windows titlebar.
//!
//! Left zone: monochrome Skarn mark + sidebar toggle (`Ctrl+B`).
//! Center zone: borderless single-line active session title + matte drag region.
//! Right zone: transcript view mode switcher (`Normal` / `Thinking` / `Verbose` / `Summary`, `Ctrl+O`)
//! and clean Windows caption controls (`Min` / `Max` / `Close`).

use gpui::{
    anchored, deferred, div, prelude::*, px, Anchor, Context, Entity, FontWeight, Render, Window,
    WindowControlArea,
};

use crate::runtime_bridge::{RuntimeBridge, TranscriptViewMode};
use crate::theme::{
    StudioTheme, FONT_MONO, RADIUS_1, RADIUS_2, RADIUS_MD, RADIUS_SM, TITLEBAR_HEIGHT_PX,
};

pub struct TitlebarView {
    bridge: Entity<RuntimeBridge>,
    theme: StudioTheme,
    view_menu_open: bool,
}

impl TitlebarView {
    pub fn new(bridge: Entity<RuntimeBridge>, theme: StudioTheme, cx: &mut Context<Self>) -> Self {
        cx.observe(&bridge, |_, _, cx| cx.notify()).detach();
        Self {
            bridge,
            theme,
            view_menu_open: false,
        }
    }

    fn render_skarn_mark(&self) -> impl IntoElement {
        let t = self.theme;
        // Monochrome geometric Skarn emblem (16x16 stepped basalt crystal mark)
        div()
            .w(px(16.0))
            .h(px(16.0))
            .rounded(px(RADIUS_2))
            .border_1()
            .border_color(t.grid_major)
            .bg(t.elevated)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded(px(RADIUS_1))
                    .border_1()
                    .border_color(t.ink_bright)
                    .bg(t.pyrite),
            )
    }

    fn render_view_mode_switcher(
        &mut self,
        active_mode: TranscriptViewMode,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let open = self.view_menu_open;

        div()
            .id("titlebar-view-mode-root")
            .relative()
            .child(
                div()
                    .id("titlebar-view-mode-trigger")
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(RADIUS_SM))
                    .border_1()
                    .border_color(if open { t.pyrite } else { t.grid_minor })
                    .bg(if open { t.surface_3 } else { t.elevated })
                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(t.ink_primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.view_menu_open = !this.view_menu_open;
                        cx.notify();
                    }))
                    .child(format!("View: {}", active_mode.label()))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(t.ink_muted)
                            .child(if open { "▲" } else { "▼" }),
                    ),
            )
            .when(open, |this| {
                this.child(
                    deferred(
                        anchored()
                            .anchor(Anchor::TopRight)
                            .snap_to_window_with_margin(px(8.0))
                            .child(
                                div()
                                    .id("titlebar-view-mode-popover")
                                    .mt(px(4.0))
                                    .w(px(192.0))
                                    .p(px(4.0))
                                    .rounded(px(RADIUS_MD))
                                    .bg(t.surface_floating)
                                    .border_1()
                                    .border_color(t.grid_major)
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                        this.view_menu_open = false;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .text_size(px(11.0))
                                            .text_color(t.ink_muted)
                                            .child("Transcript view")
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(10.0))
                                                    .child("Ctrl+O"),
                                            ),
                                    )
                                    .children(TranscriptViewMode::ALL.into_iter().map(|mode| {
                                        let selected = mode == active_mode;
                                        div()
                                            .id(("view-mode-opt", mode as usize))
                                            .h(px(28.0))
                                            .px(px(8.0))
                                            .rounded(px(RADIUS_SM))
                                            .bg(if selected {
                                                t.surface_active
                                            } else {
                                                t.surface_floating
                                            })
                                            .hover(|s| s.bg(t.surface_hover))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .text_size(px(12.0))
                                            .text_color(if selected {
                                                t.ink_bright
                                            } else {
                                                t.ink_primary
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.bridge.update(cx, |b, cx| {
                                                    b.set_view_mode(mode, cx);
                                                });
                                                this.view_menu_open = false;
                                                cx.notify();
                                            }))
                                            .child(mode.label())
                                            .when(selected, |row| {
                                                row.child(
                                                    div()
                                                        .text_size(px(11.0))
                                                        .text_color(t.pyrite)
                                                        .child("✓"),
                                                )
                                            })
                                    })),
                            ),
                    )
                    .priority(10),
                )
            })
    }
}

impl Render for TitlebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let (title, sidebar_open, view_mode) = self.bridge.read_with(cx, |b, _| {
            (b.active_session_title(), b.sidebar_open, b.view_mode)
        });
        let maximized = window.is_maximized();

        div()
            .id("studio-titlebar")
            .h(px(TITLEBAR_HEIGHT_PX))
            .w_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.grid_major)
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            // Zone 1: Left identity + sidebar toggle
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("titlebar-brand-drag")
                            .window_control_area(WindowControlArea::Drag)
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(self.render_skarn_mark()),
                    )
                    .child(
                        div()
                            .id("titlebar-sidebar-toggle")
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(RADIUS_SM))
                            .bg(if sidebar_open { t.elevated } else { t.surface })
                            .border_1()
                            .border_color(if sidebar_open {
                                t.grid_minor
                            } else {
                                t.surface
                            })
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(if sidebar_open {
                                t.ink_bright
                            } else {
                                t.ink_secondary
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.toggle_sidebar(cx));
                            }))
                            .child(if sidebar_open { "◧" } else { "▭" }),
                    ),
            )
            // Zone 2: Center borderless single-line active session title + drag space
            .child(
                div()
                    .id("titlebar-center-drag")
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(12.0))
                    .child(
                        div()
                            .max_w(px(460.0))
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_bright)
                            .child(title),
                    ),
            )
            // Zone 3: View mode switcher + hairline divider + native window controls
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(self.render_view_mode_switcher(view_mode, cx))
                    .child(div().w(px(1.0)).h(px(16.0)).mx(px(2.0)).bg(t.grid_major))
                    .child(
                        div()
                            .id("win-ctrl-min")
                            .window_control_area(WindowControlArea::Min)
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(t.ink_secondary)
                            .on_click(|_, window, _| window.minimize_window())
                            .child("─"),
                    )
                    .child(
                        div()
                            .id("win-ctrl-max")
                            .window_control_area(WindowControlArea::Max)
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(t.ink_secondary)
                            .on_click(|_, window, _| window.zoom_window())
                            .child(if maximized { "❐" } else { "□" }),
                    )
                    .child(
                        div()
                            .id("win-ctrl-close")
                            .window_control_area(WindowControlArea::Close)
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.err_well).text_color(t.err))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(t.ink_secondary)
                            .on_click(|_, window, _| window.remove_window())
                            .child("✕"),
                    ),
            )
    }
}
