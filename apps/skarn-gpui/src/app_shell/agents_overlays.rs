use std::sync::Arc;

use gpui::{
    div, img, prelude::*, px, App, ClipboardItem, Context, FontWeight, MouseButton, ObjectFit,
    Window,
};

use super::agents_window::AgentsWindow;
use crate::image_preview_window::{open_image_preview_window, PreviewImageData};
use crate::inspector_pane;
use crate::theme::{
    self, tabular_nums, StudioTheme, FONT_MONO, RADIUS_SM, SPACE_2, SPACE_3, SPACE_4, SPACE_6,
    TYPE_BADGE, TYPE_UI,
};
use crate::toasts;
use crate::ui::motion::{FrameTelemetry, FRAME_BUDGET_120HZ_MS};
use crate::ui::{self, icon, ButtonVariant, StudioButton, StudioIcon, ICON_MD};

impl AgentsWindow {
    pub(super) fn render_lightbox_overlay(
        &mut self,
        data: PreviewImageData,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let meta = data.metadata_label();
        let filename = data.filename.clone();
        let popout_data = data.clone();
        let copy_data = data.clone();

        div()
            .id("agents-image-lightbox")
            .absolute()
            .inset_0()
            .bg(t.scrim)
            .flex()
            .items_center()
            .justify_center()
            .p(px(SPACE_6))
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.bridge.update(cx, |b, cx| b.close_lightbox(cx));
            }))
            .child(
                div()
                    .id("agents-image-lightbox-card")
                    .w_full()
                    .max_w(px(920.0))
                    .max_h(px(720.0))
                    .rounded(px(RADIUS_SM))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(t.grid_major)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .h(px(38.0))
                            .px(px(SPACE_3))
                            .bg(t.surface)
                            .border_b_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_3))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(icon(StudioIcon::Image, ICON_MD, t.ink_muted))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(TYPE_UI))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.ink_bright)
                                            .child(filename),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_muted)
                                            .child(meta),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .flex_shrink_0()
                                    .child(
                                        StudioButton::new(
                                            "lightbox-copy-btn",
                                            "Copy Image",
                                            t,
                                            ButtonVariant::Ghost,
                                            Some(StudioIcon::Copy),
                                            false,
                                        )
                                        .h(px(24.0))
                                        .px(px(SPACE_2))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_image(
                                                    &copy_data.to_clipboard_image(),
                                                ));
                                                this.bridge.update(cx, |b, cx| {
                                                    b.push_toast(
                                                        toasts::ToastTone::Ok,
                                                        "Image copied",
                                                        None,
                                                        None,
                                                        cx,
                                                    );
                                                });
                                            }),
                                        ),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "lightbox-popout-btn",
                                            "Pop Out",
                                            t,
                                            ButtonVariant::Accent,
                                            Some(StudioIcon::PopOut),
                                            false,
                                        )
                                        .h(px(24.0))
                                        .px(px(SPACE_2))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                let bridge = this.bridge.clone();
                                                let data = popout_data.clone();
                                                this.bridge
                                                    .update(cx, |b, cx| b.close_lightbox(cx));
                                                open_image_preview_window(data, bridge, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        StudioButton::icon_only(
                                            "lightbox-close-btn",
                                            t,
                                            StudioIcon::Close,
                                            24.0,
                                            t.ink_secondary,
                                            t.err_well,
                                        )
                                        .tooltip(ui::studio_tooltip(t, "Close preview (Esc)"))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.bridge
                                                    .update(cx, |b, cx| b.close_lightbox(cx));
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .bg(t.well)
                            .p(px(SPACE_4))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(data.image_source())
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    ),
            )
    }

    pub(super) fn render_floating_overview_popover(
        &self,
        t: StudioTheme,
        reduce_motion: bool,
        agent_pane_w: f32,
        window: &Window,
        cx: &App,
    ) -> impl IntoElement {
        let snap = self
            .bridge
            .read_with(cx, |b, _| inspector_pane::OverviewSnapshot::capture(b));
        let viewport_h = f32::from(window.viewport_size().height);
        let max_overview_h = (viewport_h - theme::TITLEBAR_HEIGHT_PX - 180.0).clamp(180.0, 460.0);
        let bridge_for_dock = self.bridge.clone();
        let bridge_for_close = self.bridge.clone();
        let bridge_for_body = self.bridge.clone();
        let header = div()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .px(px(SPACE_2))
            .py(px(theme::SPACE_1))
            .border_b_1()
            .border_color(t.grid_minor)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::TYPE_UI))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.ink_bright)
                    .child("Overview"),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_HALF))
                    .child(
                        StudioButton::icon_only(
                            "overview-popover-dock-btn",
                            t,
                            StudioIcon::PanelRight,
                            theme::CONTROL_H_XS,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .debug_selector(|| "overview-popover-dock-btn".to_string())
                        .tooltip(ui::studio_tooltip(t, "Dock in sidebar"))
                        .on_click(move |_, _, cx| {
                            bridge_for_dock.update(cx, |b, cx| b.dock_inspector_overview(cx));
                        }),
                    )
                    .child(
                        StudioButton::icon_only(
                            "overview-popover-close-btn",
                            t,
                            StudioIcon::Close,
                            theme::CONTROL_H_XS,
                            t.ink_muted,
                            t.surface_hover,
                        )
                        .debug_selector(|| "overview-popover-close-btn".to_string())
                        .tooltip(ui::studio_tooltip(t, "Hide Overview (Esc)"))
                        .on_click(move |_, _, cx| {
                            bridge_for_close.update(cx, |b, cx| {
                                let _ = b.close_overview_popover(cx);
                            });
                        }),
                    ),
            );
        let content = inspector_pane::render_overview_hub_body(
            "overview-popover",
            &snap,
            5,
            t,
            reduce_motion,
            bridge_for_body,
            None,
        );
        div()
            .id("overview-popover-body")
            .debug_selector(|| "overview-popover-body".to_string())
            .absolute()
            .top(px(8.0))
            .right(px(8.0))
            .w(px(300.0))
            .max_w(px((agent_pane_w - 16.0).max(200.0)))
            .max_h(px(max_overview_h))
            .rounded(px(theme::RADIUS_MD))
            .bg(t.surface_floating)
            .border_1()
            .border_color(t.grid_major)
            .overflow_hidden()
            .flex()
            .flex_col()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_scroll(|_, _, cx| {
                cx.stop_propagation();
            })
            .child(header)
            .child(
                div()
                    .id("overview-popover-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .p(px(theme::SPACE_1))
                    .child(content),
            )
    }
}

pub(super) fn render_frame_timing_hud(
    telemetry: &Arc<FrameTelemetry>,
    t: StudioTheme,
) -> impl IntoElement {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let epoch = *EPOCH.get_or_init(std::time::Instant::now);
    telemetry.record_frame_secs(epoch.elapsed().as_secs_f64());
    let snap = telemetry.snapshot();
    let budget_color = if snap.p99_ms <= FRAME_BUDGET_120HZ_MS {
        t.ok
    } else if snap.p99_ms <= FRAME_BUDGET_120HZ_MS * 2.0 {
        t.warn
    } else {
        t.err
    };
    let idle_label = if snap.active_animations == 0 {
        "0 idle".to_string()
    } else {
        format!("{} active", snap.active_animations)
    };
    div()
        .id("frame-timing-hud")
        .debug_selector(|| "frame-timing-hud".to_string())
        .absolute()
        .top(px(theme::TITLEBAR_HEIGHT_PX + 8.0))
        .right(px(12.0))
        .h(px(22.0))
        .px(px(SPACE_2))
        .rounded(px(theme::RADIUS_PILL))
        .bg(t.surface_floating)
        .border_1()
        .border_color(budget_color.alpha(0.65))
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .font_family(FONT_MONO)
        .font_features(tabular_nums())
        .text_size(px(TYPE_BADGE))
        .text_color(t.ink_secondary)
        .occlude()
        .child(
            div()
                .w(px(6.0))
                .h(px(6.0))
                .rounded(px(theme::RADIUS_PILL))
                .bg(budget_color),
        )
        .child(format!(
            "avg {:.2}ms · p99 {:.2}ms · {idle_label}",
            snap.avg_ms, snap.p99_ms
        ))
}
