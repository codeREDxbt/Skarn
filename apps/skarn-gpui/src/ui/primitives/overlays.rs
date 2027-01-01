//! Floating Studio v3 overlay primitives: tooltips, modals, and anchored popovers.

use std::time::Duration;

use gpui::{
    anchored, canvas, deferred, div, point, prelude::*, px, Anchor, Animation, AnimationExt,
    AnyElement, AnyView, App, Bounds, Context, Div, FocusHandle, MouseButton, MouseDownEvent,
    Pixels, Render, SharedString, Stateful, Window,
};

use crate::theme::{
    StudioTheme, FONT_UI, RADIUS_2, RADIUS_LG, RADIUS_MD, SPACE_1, SPACE_2, SPACE_6, SPACE_HALF,
    TYPE_BADGE,
};

// ---------------------------------------------------------------------------
// StudioTooltip (shared lightweight tooltip view for icon-only controls)
// ---------------------------------------------------------------------------

pub struct StudioTooltip {
    text: SharedString,
    theme: StudioTheme,
}

impl StudioTooltip {
    pub fn new(theme: StudioTheme, text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            theme,
        }
    }
}

impl Render for StudioTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_2))
            .bg(self.theme.surface_floating)
            .border_1()
            .border_color(self.theme.grid_major)
            .font_family(FONT_UI)
            .text_size(px(TYPE_BADGE))
            .text_color(self.theme.ink_primary)
            .child(self.text.clone())
    }
}

/// Build a `.tooltip(...)` closure displaying a semantic Studio v3 tooltip label.
pub fn studio_tooltip(
    theme: StudioTheme,
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label: SharedString = text.into();
    move |_, cx| cx.new(|_| StudioTooltip::new(theme, label.clone())).into()
}

// ---------------------------------------------------------------------------
// StudioModal
// ---------------------------------------------------------------------------

/// Centered matte dialog shell with backdrop scrim. Callers handle `Esc` via
/// action binding on their modal root or backdrop click closure.
pub struct StudioModal;

impl StudioModal {
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        id: impl Into<SharedString>,
        theme: StudioTheme,
        width_px: f32,
        height_px: f32,
        body: AnyElement,
        on_backdrop_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let id_str: SharedString = id.into();
        let surface_id = SharedString::from(format!("{id_str}-surface"));
        deferred(
            div()
                .id(id_str)
                .absolute()
                .inset_0()
                .overflow_hidden()
                .bg(theme.scrim)
                .flex()
                .items_center()
                .justify_center()
                .p(px(SPACE_6))
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, on_backdrop_click)
                .child(
                    div()
                        .id(surface_id)
                        .w(px(width_px))
                        .max_w_full()
                        .min_w_0()
                        .h(px(height_px))
                        .max_h_full()
                        .min_h_0()
                        .rounded(px(RADIUS_LG))
                        .bg(theme.surface_floating)
                        .border_1()
                        .border_color(theme.grid_major)
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .occlude()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .w_full()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .child(body),
                        ),
                ),
        )
        .priority(50)
        .into_any_element()
    }
}

// ---------------------------------------------------------------------------
// StudioPopover
// ---------------------------------------------------------------------------

/// Anchored, viewport-clamped floating matte popover container.
pub struct StudioPopover;

impl StudioPopover {
    /// Returns `true` strictly when the popover entrance animation should tick.
    #[inline]
    pub const fn should_animate(reduce_motion: bool) -> bool {
        !reduce_motion
    }

    /// Shared matte floating popover container: single surface (`surface_floating`),
    /// single hairline border (`grid_major`), single radius (`RADIUS_MD`), single padding
    /// (`SPACE_1` default; callers may override via `.p(px(SPACE_2))`), zero ad-hoc drop shadows.
    pub fn panel(id: impl Into<SharedString>, theme: StudioTheme, width_px: f32) -> Stateful<Div> {
        let id_str: SharedString = id.into();
        div()
            .id(id_str)
            .relative()
            .w(px(width_px))
            .max_w_full()
            .p(px(SPACE_1))
            .rounded(px(RADIUS_MD))
            .bg(theme.surface_floating)
            .border_1()
            .border_color(theme.grid_major)
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
    }

    pub fn render(
        id: impl Into<SharedString>,
        theme: StudioTheme,
        anchor: Anchor,
        width_px: f32,
        reduce_motion: bool,
        body: AnyElement,
    ) -> AnyElement {
        let id_str: SharedString = id.into();
        let panel = Self::panel(id_str.clone(), theme, width_px).child(body);

        let animated_panel = if Self::should_animate(reduce_motion) {
            let anim_id = SharedString::from(format!("{id_str}-enter"));
            panel
                .with_animation(
                    anim_id,
                    Animation::new(Duration::from_millis(110))
                        .with_easing(crate::ui::motion::ease_out_cubic),
                    |el, delta| el.opacity(delta).top(px(SPACE_1 * (1.0 - delta))),
                )
                .into_any_element()
        } else {
            panel.into_any_element()
        };

        deferred(
            anchored()
                .anchor(anchor)
                .snap_to_window_with_margin(px(SPACE_2))
                .child(animated_panel),
        )
        .priority(20)
        .into_any_element()
    }

    /// Wrap a trigger and an optional anchored popover completely out of normal flex flow,
    /// eliminating vertical layout jumps and unifying trigger-bounds `on_mouse_down_out`
    /// exclusion + `Esc` dismissal.
    #[allow(clippy::too_many_arguments)]
    pub fn render_anchored_trigger(
        root_id: impl Into<SharedString>,
        popover_id: impl Into<SharedString>,
        theme: StudioTheme,
        anchor: Anchor,
        offset_y_px: f32,
        width_px: f32,
        open: bool,
        reduce_motion: bool,
        trigger: AnyElement,
        trigger_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
        popover_focus: Option<FocusHandle>,
        body: Option<AnyElement>,
        on_dismiss: impl Fn(&mut Window, &mut App) + Clone + 'static,
    ) -> Stateful<Div> {
        let root_id: SharedString = root_id.into();
        let popover_id: SharedString = popover_id.into();
        let bounds_probe_sink = trigger_bounds.clone();
        let on_dismiss_key = on_dismiss.clone();
        let mut host = div()
            .id(root_id)
            .relative()
            .child(
                div().relative().child(trigger).child(
                    canvas(
                        move |bounds, _, _| {
                            bounds_probe_sink.set(Some(bounds));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                ),
            )
            .on_key_down(move |ev, window, cx| {
                if open && ev.keystroke.key.eq_ignore_ascii_case("escape") {
                    cx.stop_propagation();
                    on_dismiss_key(window, cx);
                }
            });

        if open {
            if let Some(menu_body) = body {
                let is_right = matches!(anchor, Anchor::TopRight | Anchor::BottomRight);
                let out_bounds = trigger_bounds;
                let wrapped_body = div()
                    .when_some(popover_focus, |el, fh| el.track_focus(&fh))
                    .on_mouse_down_out(move |ev: &MouseDownEvent, window, cx| {
                        if out_bounds.get().is_some_and(|b| b.contains(&ev.position)) {
                            return;
                        }
                        on_dismiss(window, cx);
                    })
                    .child(menu_body)
                    .into_any_element();

                let pin = div()
                    .absolute()
                    .top_full()
                    .when(is_right, |d| d.right_0())
                    .when(!is_right, |d| d.left_0())
                    .w(px(0.0))
                    .h(px(0.0))
                    .child(
                        deferred(
                            anchored()
                                .anchor(anchor)
                                .offset(point(px(0.0), px(offset_y_px)))
                                .snap_to_window_with_margin(px(SPACE_2))
                                .child({
                                    let panel = Self::panel(popover_id.clone(), theme, width_px)
                                        .child(wrapped_body);
                                    if Self::should_animate(reduce_motion) {
                                        panel
                                            .with_animation(
                                                SharedString::from(format!("{popover_id}-enter")),
                                                Animation::new(Duration::from_millis(110))
                                                    .with_easing(crate::ui::motion::ease_out_cubic),
                                                |el, delta| {
                                                    el.opacity(delta)
                                                        .top(px(SPACE_1 * (1.0 - delta)))
                                                },
                                            )
                                            .into_any_element()
                                    } else {
                                        panel.into_any_element()
                                    }
                                }),
                        )
                        .priority(20),
                    );
                host = host.child(pin);
            }
        }
        host
    }
}
