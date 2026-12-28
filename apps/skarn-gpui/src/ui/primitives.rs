//! Reusable Studio v3 UI Primitives for `skarn-gpui`.
//!
//! Strict anti-slop discipline: matte surfaces, 1px architectural hairlines,
//! concentric radii (`4px` / `6px` / `10px` / `14px`), zero glow/glass effects.

use std::ops::Range;
use std::time::Duration;

use gpui::{
    actions, anchored, canvas, deferred, div, fill, point, prelude::*, px, relative, size, Anchor,
    Animation, AnimationExt, AnyElement, AnyView, App, Bounds, ClipboardItem, Context, CursorStyle,
    Div, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    Focusable, FontWeight, GlobalElementId, KeyBinding, LayoutId, LineCap, LineJoin, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, PathBuilder, PathStyle, Pixels, Point,
    Render, Rgba, SharedString, Stateful, StrokeOptions, Style, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, WrappedLine,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::{
    concentric_radius, lh_ui, light_accent, mix_rgba, tabular_nums, StudioTheme, ThemeVariant,
    CONTROL_H_LG, CONTROL_H_MD, CONTROL_H_SM, FONT_MONO, FONT_UI, RADIUS_2, RADIUS_LG, RADIUS_MD,
    RADIUS_SM, SIDEBAR_ACCENT_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_6, SPACE_HALF, TYPE_BADGE,
    TYPE_COMPACT, TYPE_UI,
};
use crate::ui::context_menu::{ContextMenuEntry, ContextMenuItem, StudioContextMenu};
use crate::ui::icons::{icon, StudioIcon, ICON_LG, ICON_MD, ICON_SM};

// ---------------------------------------------------------------------------
// Keybindings for reusable single-line `StudioTextInput`
// ---------------------------------------------------------------------------

actions!(
    studio_input,
    [
        InputSubmit,
        InputCancel,
        InputBackspace,
        InputDelete,
        InputLeft,
        InputRight,
        InputSelectLeft,
        InputSelectRight,
        InputSelectAll,
        InputHome,
        InputEnd,
        InputPaste,
        InputCopy,
        InputCut,
    ]
);

pub fn register_input_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", InputSubmit, Some("StudioTextInput")),
        KeyBinding::new("escape", InputCancel, Some("StudioTextInput")),
        KeyBinding::new("backspace", InputBackspace, Some("StudioTextInput")),
        KeyBinding::new("delete", InputDelete, Some("StudioTextInput")),
        KeyBinding::new("left", InputLeft, Some("StudioTextInput")),
        KeyBinding::new("right", InputRight, Some("StudioTextInput")),
        KeyBinding::new("shift-left", InputSelectLeft, Some("StudioTextInput")),
        KeyBinding::new("shift-right", InputSelectRight, Some("StudioTextInput")),
        KeyBinding::new("home", InputHome, Some("StudioTextInput")),
        KeyBinding::new("end", InputEnd, Some("StudioTextInput")),
        KeyBinding::new("ctrl-a", InputSelectAll, Some("StudioTextInput")),
        KeyBinding::new("ctrl-v", InputPaste, Some("StudioTextInput")),
        KeyBinding::new("ctrl-c", InputCopy, Some("StudioTextInput")),
        KeyBinding::new("ctrl-x", InputCut, Some("StudioTextInput")),
    ]);
}

// ---------------------------------------------------------------------------
// StudioButton
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub enum ButtonVariant {
    Ghost,
    Hairline,
    Accent,
    Danger,
}

/// Tactile Studio v3 button builder returning a `Stateful<Div>` so callers can
/// attach `.on_click(...)`, tooltips, or extra layout modifiers directly.
#[allow(dead_code)]
pub struct StudioButton;

impl StudioButton {
    #[allow(clippy::too_many_arguments, clippy::new_ret_no_self)]
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        theme: StudioTheme,
        variant: ButtonVariant,
        icon_kind: Option<StudioIcon>,
        disabled: bool,
    ) -> Stateful<Div> {
        let label_str: SharedString = label.into();
        let (bg, border, fg, hover_bg) = match variant {
            ButtonVariant::Ghost => (
                theme.surface.alpha(0.0),
                theme.surface.alpha(0.0),
                theme.ink_secondary,
                theme.surface_hover,
            ),
            ButtonVariant::Hairline => (
                theme.elevated,
                theme.grid_major,
                theme.ink_primary,
                theme.surface_hover,
            ),
            ButtonVariant::Accent => (theme.pyrite, theme.pyrite, theme.pyrite_ink, theme.pyrite),
            ButtonVariant::Danger => (theme.err_well, theme.err, theme.err, theme.err_well),
        };

        let mut base = div()
            .id(id)
            .h(px(CONTROL_H_MD))
            .max_w_full()
            .min_w_0()
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(if disabled { theme.surface } else { bg })
            .border_1()
            .border_color(if disabled { theme.grid_minor } else { border })
            .overflow_hidden()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(SPACE_1))
            .text_size(px(TYPE_UI))
            .font_weight(match variant {
                ButtonVariant::Accent => FontWeight::SEMIBOLD,
                _ => FontWeight::MEDIUM,
            })
            .text_color(if disabled { theme.ink_disabled } else { fg });

        if !disabled {
            let pyrite = theme.pyrite;
            let active_bg = theme.surface_active;
            base = base
                .cursor_pointer()
                .hover(move |s| match variant {
                    ButtonVariant::Accent | ButtonVariant::Danger => s.opacity(0.9),
                    _ => s.bg(hover_bg).border_color(theme.grid_intersect),
                })
                .active(move |s| match variant {
                    ButtonVariant::Accent | ButtonVariant::Danger => s.opacity(0.8),
                    _ => s.bg(active_bg).border_color(theme.grid_intersect),
                })
                .focus_visible(move |s| s.border_color(pyrite));
        }

        if let Some(ic) = icon_kind {
            base = base.child(icon(
                ic,
                ICON_SM,
                if disabled { theme.ink_disabled } else { fg },
            ));
        }
        if !label_str.is_empty() {
            base = base.child(div().min_w_0().truncate().child(label_str));
        }
        base
    }

    /// Variant of [`Self::new`] accepting a pre-built icon element (e.g. an active
    /// `spinner_icon`) so busy buttons animate cleanly without forfeiting button chrome.
    pub fn new_with_icon_element(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        theme: StudioTheme,
        variant: ButtonVariant,
        icon_el: AnyElement,
        disabled: bool,
    ) -> Stateful<Div> {
        let label_str: SharedString = label.into();
        let base = Self::new(id, "", theme, variant, None, disabled).child(icon_el);
        if label_str.is_empty() {
            base
        } else {
            base.child(div().min_w_0().truncate().child(label_str))
        }
    }

    pub fn icon_only(
        id: impl Into<ElementId>,
        theme: StudioTheme,
        icon_kind: StudioIcon,
        size_px: f32,
        fg: gpui::Rgba,
        hover_bg: gpui::Rgba,
    ) -> Stateful<Div> {
        let icon_sz = if size_px >= 32.0 {
            ICON_LG
        } else if size_px >= 26.0 {
            ICON_MD
        } else {
            ICON_SM
        };
        let pyrite = theme.pyrite;
        let active_bg = theme.surface_active;
        div()
            .id(id)
            .w(px(size_px))
            .h(px(size_px))
            .rounded(px(RADIUS_SM))
            .overflow_hidden()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .active(move |s| s.bg(active_bg))
            .focus_visible(move |s| s.border_1().border_color(pyrite))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(icon(icon_kind, icon_sz, fg))
    }
}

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
// StudioEyebrow & StudioKeycap (T6)
// ---------------------------------------------------------------------------

/// Shared uppercase section eyebrow (`FONT_UI` `10px` `SEMIBOLD`).
pub struct StudioEyebrow;

impl StudioEyebrow {
    pub fn render(theme: StudioTheme, label: &str) -> Div {
        div()
            .font_family(FONT_UI)
            .text_size(px(TYPE_BADGE))
            .line_height(lh_ui(TYPE_BADGE))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.ink_muted)
            .child(label.to_ascii_uppercase())
    }
}

/// Shared monospace keyboard-shortcut keycap (`FONT_MONO` `10px` `tabular-nums`).
pub struct StudioKeycap;

impl StudioKeycap {
    pub fn render(theme: StudioTheme, label: impl Into<SharedString>) -> Div {
        div()
            .flex_shrink_0()
            .px(px(SPACE_1))
            .py(px(SPACE_HALF))
            .rounded(px(concentric_radius(RADIUS_SM, SPACE_1)))
            .bg(theme.elevated)
            .border_1()
            .border_color(theme.grid_minor)
            .font_family(FONT_MONO)
            .font_features(tabular_nums())
            .text_size(px(TYPE_BADGE))
            .line_height(lh_ui(TYPE_BADGE))
            .text_color(theme.ink_muted)
            .child(label.into())
    }
}

// ---------------------------------------------------------------------------
// StudioCallout
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub enum CalloutTone {
    Accent,
    Info,
    Ok,
    Warn,
    Error,
}

/// Studio v3 `1px` hairline callout with `2px` left mineral accent stripe,
/// concise headline, optional detail, and optional trailing action.
pub struct StudioCallout;

#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub(crate) struct RowBoundsSnapshot {
    pub label: String,
    pub card: Option<Bounds<Pixels>>,
    pub text_col: Option<Bounds<Pixels>>,
    pub action: Option<Bounds<Pixels>>,
}

#[cfg(test)]
thread_local! {
    static TEST_ROW_BOUNDS: std::cell::RefCell<Option<Vec<RowBoundsSnapshot>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn begin_row_bounds_capture() {
    TEST_ROW_BOUNDS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
}

#[cfg(test)]
pub(crate) fn take_row_bounds_capture() -> Vec<RowBoundsSnapshot> {
    TEST_ROW_BOUNDS.with(|slot| slot.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
fn alloc_row_probe(label: impl Into<String>) -> Option<usize> {
    TEST_ROW_BOUNDS.with(|slot| {
        let mut guard = slot.borrow_mut();
        let list = guard.as_mut()?;
        let idx = list.len();
        list.push(RowBoundsSnapshot {
            label: label.into(),
            ..Default::default()
        });
        Some(idx)
    })
}

#[cfg(test)]
fn record_row_probe(
    idx: usize,
    apply: impl FnOnce(&mut RowBoundsSnapshot, Bounds<Pixels>) + 'static,
) -> AnyElement {
    gpui::canvas(
        move |bounds, _, _| {
            TEST_ROW_BOUNDS.with(|slot| {
                if let Some(list) = slot.borrow_mut().as_mut() {
                    if let Some(entry) = list.get_mut(idx) {
                        apply(entry, bounds);
                    }
                }
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

impl StudioCallout {
    pub fn render(
        theme: StudioTheme,
        tone: CalloutTone,
        headline: impl Into<SharedString>,
        detail: Option<SharedString>,
        action: Option<AnyElement>,
    ) -> Div {
        let (stripe, well, icon_kind) = match tone {
            CalloutTone::Accent => (theme.pyrite, theme.elevated, StudioIcon::Spark),
            CalloutTone::Info => (theme.info, theme.info_well, StudioIcon::Terminal),
            CalloutTone::Ok => (theme.ok, theme.ok_well, StudioIcon::Check),
            CalloutTone::Warn => (theme.warn, theme.warn_well, StudioIcon::Warning),
            CalloutTone::Error => (theme.err, theme.err_well, StudioIcon::Error),
        };
        let headline: SharedString = headline.into();
        let stack_action = detail.is_some();
        #[cfg(test)]
        let probe_idx = alloc_row_probe(format!("callout:{headline}"));

        let text_col = {
            let col = div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(SPACE_HALF))
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(TYPE_UI))
                        .line_height(lh_ui(TYPE_UI))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.ink_bright)
                        .child(headline),
                )
                .when_some(detail, |col, text| {
                    col.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_UI))
                            .line_height(lh_ui(TYPE_UI))
                            .text_color(theme.ink_secondary)
                            .child(text),
                    )
                });
            #[cfg(test)]
            let col = if let Some(idx) = probe_idx {
                col.child(record_row_probe(idx, |e, b| e.text_col = Some(b)))
            } else {
                col
            };
            col
        };

        let header_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_start()
            .gap(px(SPACE_2))
            .child(
                div()
                    .h(lh_ui(TYPE_UI))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(icon(icon_kind, ICON_MD, stripe)),
            )
            .child(text_col);

        let body = if stack_action {
            // Stack action cleanly below prose aligned with the text column so narrow
            // sidebars/panes never starve paragraphs into a ~50px vertical sliver.
            div()
                .flex_1()
                .min_w_0()
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(header_row)
                .when_some(action, |col, act| {
                    let act_wrap = div()
                        .relative()
                        .w_full()
                        .min_w_0()
                        .pl(px(ICON_MD + SPACE_2))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(act);
                    #[cfg(test)]
                    let act_wrap = if let Some(idx) = probe_idx {
                        act_wrap.child(record_row_probe(idx, |e, b| e.action = Some(b)))
                    } else {
                        act_wrap
                    };
                    col.child(act_wrap)
                })
        } else {
            div()
                .flex_1()
                .min_w_0()
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(SPACE_3))
                .child(header_row.flex_1().min_w(px(140.0)))
                .when_some(action, |row, act| {
                    let act_wrap = div().relative().flex_shrink_0().child(act);
                    #[cfg(test)]
                    let act_wrap = if let Some(idx) = probe_idx {
                        act_wrap.child(record_row_probe(idx, |e, b| e.action = Some(b)))
                    } else {
                        act_wrap
                    };
                    row.child(act_wrap)
                })
        };

        let card = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .rounded(px(RADIUS_SM))
            .bg(well)
            .border_1()
            .border_color(theme.grid_minor)
            .overflow_hidden()
            .flex()
            .flex_row()
            .items_stretch()
            .child(div().w(px(SIDEBAR_ACCENT_PX)).flex_shrink_0().bg(stripe))
            .child(body);

        #[cfg(test)]
        let card = if let Some(idx) = probe_idx {
            card.child(record_row_probe(idx, |e, b| e.card = Some(b)))
        } else {
            card
        };
        card
    }
}

// ---------------------------------------------------------------------------
// StudioToggleRow
// ---------------------------------------------------------------------------

/// Studio v3 horizontal settings row card with leading icon, wrapping text
/// column (`flex_1().min_w_0().overflow_hidden()`), and non-shrinking trailing
/// control so long descriptions never clip against borders or buttons.
pub struct StudioToggleRow;

impl StudioToggleRow {
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        theme: StudioTheme,
        icon_kind: StudioIcon,
        icon_color: gpui::Rgba,
        border_color: gpui::Rgba,
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        control: AnyElement,
    ) -> Div {
        let title: SharedString = title.into();
        #[cfg(test)]
        let probe_idx = alloc_row_probe(format!("toggle:{title}"));

        let card = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_SM))
            .bg(theme.elevated)
            .border_1()
            .border_color(border_color)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(SPACE_3))
            .child(
                div()
                    .flex_1()
                    .min_w(px(160.0))
                    .overflow_hidden()
                    .flex()
                    .items_start()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .h(lh_ui(TYPE_COMPACT))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .child(icon(icon_kind, ICON_MD, icon_color)),
                    )
                    .child({
                        let text_col = div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_size(px(TYPE_COMPACT))
                                    .line_height(lh_ui(TYPE_COMPACT))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.ink_bright)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_size(px(TYPE_UI))
                                    .line_height(lh_ui(TYPE_UI))
                                    .text_color(theme.ink_secondary)
                                    .child(description.into()),
                            );
                        #[cfg(test)]
                        let text_col = if let Some(idx) = probe_idx {
                            text_col.child(record_row_probe(idx, |e, b| e.text_col = Some(b)))
                        } else {
                            text_col
                        };
                        text_col
                    }),
            )
            .child({
                let act_wrap = div().relative().flex_shrink_0().child(control);
                #[cfg(test)]
                let act_wrap = if let Some(idx) = probe_idx {
                    act_wrap.child(record_row_probe(idx, |e, b| e.action = Some(b)))
                } else {
                    act_wrap
                };
                act_wrap
            });

        #[cfg(test)]
        let card = if let Some(idx) = probe_idx {
            card.child(record_row_probe(idx, |e, b| e.card = Some(b)))
        } else {
            card
        };
        card
    }
}

// ---------------------------------------------------------------------------
// MonolithIndicator — pure-GPUI vector Cleavage Shear thinking indicator
// ---------------------------------------------------------------------------

/// Visual lifecycle state for [`MonolithIndicator`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub enum MonolithState {
    /// Active Cleavage Shear cycle (~1.8s loop; static closed hex under `reduce_motion`).
    Working,
    /// Locked closed hexagon with muted amber seam (zero motion).
    Paused,
    /// Locked closed hexagon with muted amber seam (zero motion).
    Stopped,
    /// Locked closed hexagon with muted amber seam (zero motion).
    Failed,
}

/// 64×64 master coordinate system matching `assets/brand/skarn-mark.svg`.
const MONOLITH_GRID: f32 = 64.0;
const MONOLITH_CYCLE_MS: u64 = 1800;

const MONOLITH_LEFT_HALF: [(f32, f32); 10] = [
    (29.0, 5.75),
    (8.0, 18.0),
    (8.0, 46.0),
    (29.0, 58.25),
    (29.0, 47.26),
    (36.0, 43.26),
    (36.0, 37.74),
    (22.0, 29.74),
    (22.0, 17.26),
    (29.0, 13.26),
];

const MONOLITH_LEFT_WALL: [(f32, f32); 4] =
    [(8.0, 18.0), (17.0, 23.25), (17.0, 40.75), (8.0, 46.0)];

const MONOLITH_LEFT_BOT_BEVEL: [(f32, f32); 4] =
    [(8.0, 46.0), (17.0, 40.75), (29.0, 47.75), (29.0, 58.25)];

const MONOLITH_RIGHT_HALF: [(f32, f32); 10] = [
    (35.0, 58.25),
    (56.0, 46.0),
    (56.0, 18.0),
    (35.0, 5.75),
    (35.0, 16.74),
    (28.0, 20.74),
    (28.0, 26.26),
    (42.0, 34.26),
    (42.0, 46.74),
    (35.0, 50.74),
];

const MONOLITH_RIGHT_WALL: [(f32, f32); 4] =
    [(56.0, 46.0), (47.0, 40.75), (47.0, 23.25), (56.0, 18.0)];

const MONOLITH_SPINE: [(f32, f32); 8] = [
    (32.0, 4.0),
    (32.0, 15.0),
    (25.0, 19.0),
    (25.0, 28.0),
    (39.0, 36.0),
    (39.0, 45.0),
    (32.0, 49.0),
    (32.0, 60.0),
];

const MONOLITH_PYRITE_VEIN: [(f32, f32); 14] = [
    (32.0, 5.0),
    (30.55, 14.16),
    (23.55, 18.16),
    (23.55, 28.84),
    (37.55, 36.84),
    (37.55, 44.16),
    (30.55, 48.16),
    (32.0, 59.0),
    (33.45, 49.84),
    (40.45, 45.84),
    (40.45, 35.16),
    (26.45, 27.16),
    (26.45, 19.84),
    (33.45, 15.84),
];

#[derive(Clone, Copy, Debug)]
struct MonolithPalette {
    left_face: Rgba,
    left_wall: Rgba,
    left_bot_bevel: Rgba,
    right_face: Rgba,
    right_wall: Rgba,
    right_hairline: Option<Rgba>,
    channel_core: Rgba,
    seam_rest: Rgba,
    seam_peak: Rgba,
}

fn monolith_palette(theme: StudioTheme, state: MonolithState) -> MonolithPalette {
    let highlight = if theme.variant.is_light() {
        theme.surface_3
    } else {
        theme.ink_bright
    };
    let (seam_rest, seam_peak) = match state {
        MonolithState::Working => {
            let base = light_accent(theme);
            let rest = base.alpha(0.84);
            let peak = mix_rgba(base, highlight, 0.24).alpha(1.0);
            (rest, peak)
        }
        MonolithState::Paused | MonolithState::Stopped | MonolithState::Failed => {
            let base = if theme.variant.is_light() {
                mix_rgba(theme.warn, theme.surface_3, 0.22)
            } else {
                theme.warn
            };
            let muted = base.alpha(0.55);
            (muted, muted)
        }
    };

    match theme.variant {
        ThemeVariant::AlabasterDaylight => MonolithPalette {
            left_face: theme.ink_secondary,
            left_wall: theme.ink_primary,
            left_bot_bevel: theme.ink_bright,
            right_face: theme.surface_3,
            right_wall: theme.well,
            right_hairline: Some(theme.ink_muted.alpha(0.55)),
            channel_core: theme.ink_bright,
            seam_rest,
            seam_peak,
        },
        ThemeVariant::BasaltDark | ThemeVariant::CordieriteGalaxy => MonolithPalette {
            left_face: theme.grid_major,
            left_wall: theme.grid_minor,
            left_bot_bevel: theme.surface,
            right_face: theme.ink_bright,
            right_wall: theme.ink_primary,
            right_hairline: None,
            channel_core: theme.well,
            seam_rest,
            seam_peak,
        },
    }
}

/// Cleavage Shear cadence in `[0.0, 1.0]` for normalized cycle phase `delta`:
/// - `0.00..0.28`: ease-out shear open (`0 -> 1`)
/// - `0.28..0.45`: crisp mechanical hold (`1`)
/// - `0.45..0.72`: weighted ease-in-out snap shut (`1 -> 0`)
/// - `0.72..1.00`: grounded rest (`0`)
fn cleavage_shear_factor(delta: f32) -> f32 {
    let d = delta.rem_euclid(1.0);
    if d < 0.28 {
        let u = d / 0.28;
        1.0 - (1.0 - u).powi(3)
    } else if d < 0.45 {
        1.0
    } else if d < 0.72 {
        let u = (d - 0.45) / 0.27;
        let ease = if u < 0.5 {
            4.0 * u * u * u
        } else {
            1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
        };
        1.0 - ease
    } else {
        0.0
    }
}

/// Proportional horizontal travel in logical pixels:
/// `0.8px` at `16px` (inline header/sidebar), `1.5px` at `24–28px` (waiting state).
fn shear_travel_px(size_px: f32) -> f32 {
    if size_px <= 16.0 {
        0.8
    } else if size_px >= 24.0 {
        1.5
    } else {
        let t = (size_px - 16.0) / 8.0;
        0.8 + t * 0.7
    }
}

fn fill_polygon_shifted(
    window: &mut Window,
    pts: &[(f32, f32)],
    origin: Point<Pixels>,
    scale: f32,
    dx_px: f32,
    color: Rgba,
) {
    let mut builder = PathBuilder::fill();
    let scaled: Vec<Point<Pixels>> = pts
        .iter()
        .map(|(x, y)| point(origin.x + px(x * scale + dx_px), origin.y + px(y * scale)))
        .collect();
    builder.add_polygon(&scaled, true);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn stroke_polygon_shifted(
    window: &mut Window,
    pts: &[(f32, f32)],
    origin: Point<Pixels>,
    scale: f32,
    dx_px: f32,
    width_px: f32,
    color: Rgba,
) {
    let mut builder =
        PathBuilder::stroke(px(width_px)).with_style(PathStyle::Stroke(StrokeOptions {
            line_width: width_px,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 4.0,
        }));
    let scaled: Vec<Point<Pixels>> = pts
        .iter()
        .map(|(x, y)| point(origin.x + px(x * scale + dx_px), origin.y + px(y * scale)))
        .collect();
    builder.add_polygon(&scaled, true);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn stroke_polyline(
    window: &mut Window,
    pts: &[(f32, f32)],
    origin: Point<Pixels>,
    scale: f32,
    width_px: f32,
    color: Rgba,
) {
    if pts.len() < 2 {
        return;
    }
    let mut builder =
        PathBuilder::stroke(px(width_px)).with_style(PathStyle::Stroke(StrokeOptions {
            line_width: width_px,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 4.0,
        }));
    builder.move_to(point(
        origin.x + px(pts[0].0 * scale),
        origin.y + px(pts[0].1 * scale),
    ));
    for (x, y) in &pts[1..] {
        builder.line_to(point(origin.x + px(x * scale), origin.y + px(y * scale)));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_monolith(
    bounds: Bounds<Pixels>,
    theme: StudioTheme,
    size_px: f32,
    state: MonolithState,
    shear_factor: f32,
    window: &mut Window,
) {
    let draw_size = size_px
        .min(f32::from(bounds.size.width))
        .min(f32::from(bounds.size.height))
        .max(1.0);
    let scale = draw_size / MONOLITH_GRID;
    let origin = point(
        bounds.origin.x + (bounds.size.width - px(draw_size)) * 0.5,
        bounds.origin.y + (bounds.size.height - px(draw_size)) * 0.5,
    );

    let palette = monolith_palette(theme, state);
    let clamped_factor = if matches!(state, MonolithState::Working) {
        shear_factor.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let max_offset = shear_travel_px(draw_size).min(draw_size * 0.12);
    let offset = max_offset * clamped_factor;
    let detailed = draw_size >= 20.0;

    // 1. Anchored dark cleavage channel core strictly underneath the shearing seam.
    let channel_width = (6.0 * scale + 2.0 * offset).max(1.0);
    stroke_polyline(
        window,
        &MONOLITH_SPINE,
        origin,
        scale,
        channel_width,
        palette.channel_core,
    );

    // 2. Left basalt half shifting -offset along X.
    fill_polygon_shifted(
        window,
        &MONOLITH_LEFT_HALF,
        origin,
        scale,
        -offset,
        palette.left_face,
    );
    if detailed {
        fill_polygon_shifted(
            window,
            &MONOLITH_LEFT_WALL,
            origin,
            scale,
            -offset,
            palette.left_wall,
        );
        fill_polygon_shifted(
            window,
            &MONOLITH_LEFT_BOT_BEVEL,
            origin,
            scale,
            -offset,
            palette.left_bot_bevel,
        );
    }

    // 3. Right alabaster half shifting +offset along X.
    fill_polygon_shifted(
        window,
        &MONOLITH_RIGHT_HALF,
        origin,
        scale,
        offset,
        palette.right_face,
    );
    if detailed {
        fill_polygon_shifted(
            window,
            &MONOLITH_RIGHT_WALL,
            origin,
            scale,
            offset,
            palette.right_wall,
        );
    }
    if let Some(hairline) = palette.right_hairline {
        stroke_polygon_shifted(
            window,
            &MONOLITH_RIGHT_HALF,
            origin,
            scale,
            offset,
            1.0,
            hairline,
        );
    }

    // 4. Anchored pyrite S-vein with subtle luminance/opacity lift at peak shear.
    let seam_color = mix_rgba(palette.seam_rest, palette.seam_peak, clamped_factor);
    if detailed {
        fill_polygon_shifted(
            window,
            &MONOLITH_PYRITE_VEIN,
            origin,
            scale,
            0.0,
            seam_color,
        );
    } else {
        stroke_polyline(
            window,
            &MONOLITH_SPINE,
            origin,
            scale,
            (4.0 * scale).max(1.0),
            seam_color,
        );
    }
}

/// Pure-GPUI vector Split Hexagonal Mineral Monolith indicator (`PathBuilder` +
/// `AnimationExt::with_animation`). Zero raster assets, zero Rust timers, and
/// zero animation ticks under `App::reduce_motion` or non-`Working` states.
pub struct MonolithIndicator;

impl MonolithIndicator {
    /// Returns `true` strictly when the indicator should schedule continuous animation ticks.
    #[inline]
    pub const fn is_animating(state: MonolithState, reduce_motion: bool) -> bool {
        matches!(state, MonolithState::Working) && !reduce_motion
    }

    pub fn render(
        id_prefix: impl Into<SharedString>,
        theme: StudioTheme,
        size_px: f32,
        state: MonolithState,
        reduce_motion: bool,
    ) -> Stateful<Div> {
        let prefix: SharedString = id_prefix.into();
        let outer_id = SharedString::from(format!("{prefix}-monolith"));
        let anim_id = SharedString::from(format!("{prefix}-monolith-shear"));

        let container = div()
            .id(outer_id)
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();

        if Self::is_animating(state, reduce_motion) {
            let inner = div().size_full().with_animation(
                anim_id,
                Animation::new(Duration::from_millis(MONOLITH_CYCLE_MS)).repeat_synced(),
                move |el, delta| {
                    let factor = cleavage_shear_factor(delta);
                    el.child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _cx| {
                                paint_monolith(bounds, theme, size_px, state, factor, window);
                            },
                        )
                        .size_full(),
                    )
                },
            );
            container.child(inner)
        } else {
            container.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _cx| {
                        paint_monolith(bounds, theme, size_px, state, 0.0, window);
                    },
                )
                .size_full(),
            )
        }
    }
}

// ---------------------------------------------------------------------------
// StudioEmptyState
// ---------------------------------------------------------------------------

/// Quiet matte empty state used in the Editor workbench, Diff viewer, Explorer, and Git pane.
pub struct StudioEmptyState;

impl StudioEmptyState {
    pub fn render(
        theme: StudioTheme,
        icon_kind: StudioIcon,
        title: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
        action: Option<AnyElement>,
    ) -> Div {
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(SPACE_2))
            .px(px(SPACE_6))
            .child(
                div()
                    .w(px(36.0))
                    .h(px(36.0))
                    .rounded(px(RADIUS_MD))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.grid_minor)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(icon_kind, ICON_LG, theme.ink_muted)),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_center()
                            .text_size(px(TYPE_COMPACT))
                            .line_height(lh_ui(TYPE_COMPACT))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink_primary)
                            .child(title.into()),
                    )
                    .child(
                        div()
                            .max_w(px(340.0))
                            .w_full()
                            .min_w_0()
                            .text_center()
                            .text_size(px(TYPE_UI))
                            .line_height(lh_ui(TYPE_UI))
                            .text_color(theme.ink_muted)
                            .child(subtitle.into()),
                    ),
            )
            .when_some(action, |col, act| {
                col.child(div().pt(px(SPACE_1)).child(act))
            })
    }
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

// ---------------------------------------------------------------------------
// StudioTextInput (Reusable single-line input with selection, clipboard, mask)
// ---------------------------------------------------------------------------

type OnChangeCb = Box<dyn Fn(&str, &mut Window, &mut App) + 'static>;
type OnSubmitCb = Box<dyn Fn(&str, &mut Window, &mut App) + 'static>;
type OnCancelCb = Box<dyn Fn(&mut Window, &mut App) + 'static>;

pub struct StudioTextInput {
    id: ElementId,
    theme: StudioTheme,
    focus_handle: FocusHandle,
    value: String,
    placeholder: SharedString,
    masked: bool,
    monospace: bool,
    compact: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_line: Option<WrappedLine>,
    last_line_height: Pixels,
    last_bounds: Option<Bounds<Pixels>>,
    scroll_x: Pixels,
    is_selecting: bool,
    context_menu: Option<Entity<StudioContextMenu>>,
    on_change: Option<OnChangeCb>,
    on_submit: Option<OnSubmitCb>,
    on_cancel: Option<OnCancelCb>,
}

impl StudioTextInput {
    pub fn new(
        id: impl Into<ElementId>,
        placeholder: impl Into<SharedString>,
        theme: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id: id.into(),
            theme,
            focus_handle: cx.focus_handle(),
            value: String::new(),
            placeholder: placeholder.into(),
            masked: false,
            monospace: false,
            compact: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_line: None,
            last_line_height: px(18.0),
            last_bounds: None,
            scroll_x: px(0.0),
            is_selecting: false,
            context_menu: None,
            on_change: None,
            on_submit: None,
            on_cancel: None,
        }
    }

    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        let v = value.into();
        let len = v.len();
        self.value = v;
        self.selected_range = len..len;
        self
    }

    pub fn with_masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    pub fn with_monospace(mut self, mono: bool) -> Self {
        self.monospace = mono;
        self
    }

    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn on_change(mut self, cb: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Box::new(cb));
        self
    }

    pub fn on_submit(mut self, cb: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_submit = Some(Box::new(cb));
        self
    }

    pub fn on_cancel(mut self, cb: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Box::new(cb));
        self
    }

    pub fn set_theme(&mut self, theme: StudioTheme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            if let Some(menu) = &self.context_menu {
                menu.update(cx, |m, cx| m.set_theme(theme, cx));
            }
            cx.notify();
        }
    }

    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        if self.masked != masked {
            self.masked = masked;
            cx.notify();
        }
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn set_value(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        let v = value.into();
        let len = v.len();
        self.value = v;
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_x = px(0.0);
        cx.notify();
    }

    pub fn select_all_and_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.value.len();
        self.selection_reversed = false;
        self.focus_handle.focus(window, cx);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    fn display_text(&self) -> String {
        if self.masked {
            "•".repeat(self.value.chars().count())
        } else {
            self.value.clone()
        }
    }

    fn byte_to_display_offset(&self, byte_offset: usize) -> usize {
        if !self.masked {
            return byte_offset.min(self.value.len());
        }
        let clamped = byte_offset.min(self.value.len());
        let char_count = self.value[..clamped].chars().count();
        char_count * '•'.len_utf8()
    }

    fn display_to_byte_offset(&self, disp_offset: usize) -> usize {
        if !self.masked {
            return disp_offset.min(self.value.len());
        }
        let bullet_len = '•'.len_utf8();
        let target_chars = disp_offset / bullet_len;
        self.value
            .char_indices()
            .nth(target_chars)
            .map(|(i, _)| i)
            .unwrap_or(self.value.len())
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.value.len());
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.value.len());
        if self.selection_reversed {
            self.selected_range.start = clamped;
        } else {
            self.selected_range.end = clamped;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.value
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.value
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.value.len())
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.value.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.value.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn position_for_byte(&self, byte_index: usize) -> Option<Point<Pixels>> {
        let bounds = self.last_bounds?;
        let line = self.last_line.as_ref()?;
        let disp_ix = self.byte_to_display_offset(byte_index);
        let pos = line.position_for_index(disp_ix, self.last_line_height)?;
        Some(point(
            bounds.left() + pos.x - self.scroll_x,
            bounds.top() + pos.y,
        ))
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.value.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        let Some(line) = self.last_line.as_ref() else {
            return 0;
        };
        let rel_x = (position.x - bounds.left() + self.scroll_x).max(px(0.0));
        let disp_ix =
            match line.closest_index_for_position(point(rel_x, px(0.0)), self.last_line_height) {
                Ok(i) | Err(i) => i,
            };
        self.display_to_byte_offset(disp_ix)
    }

    fn notify_change(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_change {
            let val = self.value.clone();
            cb(&val, window, cx);
        }
    }

    fn on_submit_action(&mut self, _: &InputSubmit, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_submit {
            let val = self.value.clone();
            cb(&val, window, cx);
        }
    }

    fn on_cancel_action(&mut self, _: &InputCancel, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_cancel {
            cb(window, cx);
        }
    }

    fn left(&mut self, _: &InputLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &InputRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn select_left(&mut self, _: &InputSelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &InputSelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &InputSelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.value.len();
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn home(&mut self, _: &InputHome, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &InputEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.value.len(), window, cx);
    }

    fn backspace(&mut self, _: &InputBackspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &InputDelete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if next == self.cursor_offset() {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &InputPaste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let single_line = text.replace(['\r', '\n'], "");
            self.replace_text_in_range(None, &single_line, window, cx);
        }
    }

    fn copy(&mut self, _: &InputCopy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.value[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &InputCut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.value[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        window.focus(&self.focus_handle, cx);
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn open_context_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let has_sel = !self.selected_range.is_empty();
        let has_text = !self.value.is_empty();
        let can_copy = !self.masked && has_sel;
        let has_clip_text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|t| !t.is_empty());

        let this = cx.entity().clone();
        let this_copy = this.clone();
        let this_paste = this.clone();
        let this_select_all = this.clone();
        let this_clear = this.clone();
        let this_dismiss = this.clone();

        let entries = vec![
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-cut", "Cut", move |w, cx| {
                    this.update(cx, |s, cx| s.cut(&InputCut, w, cx));
                })
                .with_shortcut("Ctrl+X")
                .disabled(!can_copy),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-copy", "Copy", move |w, cx| {
                    this_copy.update(cx, |s, cx| s.copy(&InputCopy, w, cx));
                })
                .with_icon(StudioIcon::Copy)
                .with_shortcut("Ctrl+C")
                .disabled(!can_copy),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-paste", "Paste", move |w, cx| {
                    this_paste.update(cx, |s, cx| s.paste(&InputPaste, w, cx));
                })
                .with_shortcut("Ctrl+V")
                .disabled(!has_clip_text),
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-select-all", "Select All", move |w, cx| {
                    this_select_all.update(cx, |s, cx| s.select_all(&InputSelectAll, w, cx));
                })
                .with_shortcut("Ctrl+A")
                .disabled(!has_text),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("input-clear", "Clear", move |w, cx| {
                    this_clear.update(cx, |s, cx| {
                        s.value.clear();
                        s.selected_range = 0..0;
                        s.selection_reversed = false;
                        s.marked_range = None;
                        s.scroll_x = px(0.0);
                        w.notify_text_input_changed(&s.focus_handle);
                        s.notify_change(w, cx);
                        cx.notify();
                    });
                })
                .with_icon(StudioIcon::Trash)
                .disabled(!has_text),
            ),
        ];

        let return_focus = Some(self.focus_handle.clone());
        let menu = cx.new(|cx| {
            StudioContextMenu::open(
                self.theme,
                event.position,
                entries,
                return_focus,
                move |_, cx| {
                    this_dismiss.update(cx, |s, cx| {
                        s.context_menu = None;
                        cx.notify();
                    });
                },
                window,
                cx,
            )
        });
        self.context_menu = Some(menu);
        cx.notify();
    }
}

impl Focusable for StudioTextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for StudioTextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        if self.masked {
            Some("•".repeat(self.value[range].chars().count()))
        } else {
            Some(self.value[range].to_string())
        }
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.value.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let single_line = new_text.replace(['\r', '\n'], "");
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len());
        self.value = format!(
            "{}{}{}",
            &self.value[..start],
            single_line,
            &self.value[end..]
        );
        let cursor = start + single_line.len();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.notify_change(window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let single_line = new_text.replace(['\r', '\n'], "");
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len());
        self.value = format!(
            "{}{}{}",
            &self.value[..start],
            single_line,
            &self.value[end..]
        );
        if !single_line.is_empty() {
            self.marked_range = Some(start..start + single_line.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(start);
        let inserted_len_utf16 = single_line.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + sel.start.min(inserted_len_utf16)
                        ..insertion_start_utf16 + sel.end.min(inserted_len_utf16)),
                )
            })
            .unwrap_or_else(|| start + single_line.len()..start + single_line.len());
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        self.notify_change(window, cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let start_pos = self.position_for_byte(range.start)?;
        let end_pos = self.position_for_byte(range.end)?;
        Some(
            Bounds::from_corners(
                start_pos,
                point(
                    end_pos.x.max(start_pos.x + px(2.0)),
                    end_pos.y + self.last_line_height,
                ),
            )
            .intersect(&bounds),
        )
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let idx = self.index_for_mouse_position(point);
        Some(self.offset_to_utf16(idx))
    }
}

struct SingleLineTextElement {
    input: Entity<StudioTextInput>,
}

struct SingleLinePrepaint {
    line: WrappedLine,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    line_height: Pixels,
    scroll_x: Pixels,
    show_placeholder: bool,
}

impl Element for SingleLineTextElement {
    type RequestLayoutState = ();
    type PrepaintState = SingleLinePrepaint;

    fn id(&self) -> Option<ElementId> {
        None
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
        let line_height = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = line_height.into();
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
        let state = self.input.read(cx);
        let theme = state.theme;
        let show_placeholder = state.value.is_empty();
        let text_style = window.text_style();
        let line_height = window.line_height();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let display = if show_placeholder {
            state.placeholder.to_string()
        } else {
            state.display_text()
        };
        let fg = if show_placeholder {
            theme.ink_disabled
        } else {
            theme.ink_bright
        };
        let len = display.len();
        let run = TextRun {
            len,
            font: text_style.font(),
            color: fg.into(),
            background_color: None,
            underline: (!show_placeholder)
                .then(|| {
                    state.marked_range.as_ref().map(|_| UnderlineStyle {
                        color: Some(theme.pyrite.into()),
                        thickness: px(1.0),
                        wavy: false,
                    })
                })
                .flatten(),
            strikethrough: None,
        };
        let runs = if len > 0 { vec![run] } else { Vec::new() };
        // Single-line input: shape without wrapping (`None`) and clip/scroll horizontally
        // to keep the caret visible inside the inner padding.
        let shaped = window
            .text_system()
            .shape_text(display.into(), font_size, &runs, None, None)
            .unwrap_or_default();
        let line = shaped.into_iter().next().unwrap_or_default();

        let visible_w = (bounds.size.width - px(2.0)).max(px(1.0));
        let total_w = line.size(line_height).width;
        let max_scroll_x = (total_w - visible_w).max(px(0.0));
        let mut scroll_x = if show_placeholder {
            px(0.0)
        } else {
            state.scroll_x.clamp(px(0.0), max_scroll_x)
        };
        if !show_placeholder {
            let caret_disp = state.byte_to_display_offset(state.cursor_offset());
            let caret_x = line
                .position_for_index(caret_disp, line_height)
                .map(|p| p.x)
                .unwrap_or(px(0.0));
            let caret_margin = px(4.0).min(visible_w * 0.25);
            if caret_x < scroll_x {
                scroll_x = (caret_x - caret_margin).max(px(0.0));
            } else if caret_x > scroll_x + visible_w - caret_margin {
                scroll_x = (caret_x - visible_w + caret_margin).clamp(px(0.0), max_scroll_x);
            }
        }

        let is_focused = state.focus_handle.is_focused(window);
        let mut selection = None;
        let mut cursor = None;

        if !show_placeholder && !state.selected_range.is_empty() {
            let s = state.byte_to_display_offset(state.selected_range.start);
            let e = state.byte_to_display_offset(state.selected_range.end);
            if let (Some(p1), Some(p2)) = (
                line.position_for_index(s, line_height),
                line.position_for_index(e, line_height),
            ) {
                let x1 = (bounds.left() + p1.x - scroll_x).clamp(bounds.left(), bounds.right());
                let x2 = (bounds.left() + p2.x - scroll_x).clamp(bounds.left(), bounds.right());
                if x2 > x1 {
                    selection = Some(fill(
                        Bounds::from_corners(
                            point(x1, bounds.top()),
                            point(x2, bounds.top() + line_height),
                        ),
                        theme.tint_accent_strong,
                    ));
                }
            }
        } else if is_focused {
            let x = if show_placeholder {
                px(0.0)
            } else {
                let c = state.byte_to_display_offset(state.cursor_offset());
                line.position_for_index(c, line_height)
                    .map(|p| p.x)
                    .unwrap_or(px(0.0))
            };
            let cx_pos = (bounds.left() + x - scroll_x)
                .clamp(bounds.left(), (bounds.right() - px(1.5)).max(bounds.left()));
            cursor = Some(fill(
                Bounds::new(point(cx_pos, bounds.top()), size(px(1.5), line_height)),
                theme.pyrite,
            ));
        }

        SingleLinePrepaint {
            line,
            cursor,
            selection,
            line_height,
            scroll_x,
            show_placeholder,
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
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if let Some(sel) = prepaint.selection.take() {
            window.paint_quad(sel);
        }
        let line_height = prepaint.line_height;
        let scroll_x = prepaint.scroll_x;
        // Clip strictly to the inner bounds and offset horizontally by scroll_x.
        let _ = prepaint.line.paint(
            point(bounds.left() - scroll_x, bounds.top()),
            line_height,
            TextAlign::Left,
            Some(bounds),
            window,
            cx,
        );
        if let Some(cur) = prepaint.cursor.take() {
            window.paint_quad(cur);
        }
        let line = std::mem::take(&mut prepaint.line);
        let is_placeholder = prepaint.show_placeholder;
        self.input.update(cx, |input, _| {
            input.last_bounds = Some(bounds);
            input.last_line_height = line_height;
            input.scroll_x = scroll_x;
            input.last_line = if is_placeholder { None } else { Some(line) };
        });
    }
}

impl Render for StudioTextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let is_focused = self.focus_handle.is_focused(window);
        let height = if self.compact {
            px(CONTROL_H_SM)
        } else {
            px(CONTROL_H_LG)
        };

        let menu_el = self.context_menu.clone();

        div()
            .id(self.id.clone())
            .key_context("StudioTextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::on_submit_action))
            .on_action(cx.listener(Self::on_cancel_action))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_context_menu))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .min_w_0()
            .h(height)
            .px(px(SPACE_2))
            .rounded(px(if self.compact { RADIUS_2 } else { RADIUS_SM }))
            .bg(t.well)
            .border_1()
            .border_color(if is_focused { t.pyrite } else { t.grid_minor })
            .when(!is_focused, |el| {
                el.hover(move |s| s.border_color(t.grid_major))
            })
            .focus_visible(move |s| s.border_color(t.pyrite))
            .flex()
            .items_center()
            .overflow_hidden()
            .when(self.monospace, |el| el.font_family(FONT_MONO))
            .text_size(px(if self.compact { TYPE_UI } else { TYPE_COMPACT }))
            .line_height(lh_ui(if self.compact { TYPE_UI } else { TYPE_COMPACT }))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .child(SingleLineTextElement {
                        input: cx.entity().clone(),
                    }),
            )
            .when_some(menu_el, |el, menu| el.child(menu))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    async fn studio_text_input_scrolls_horizontally_to_caret_and_clips(
        cx: &mut gpui::TestAppContext,
    ) {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(160.0), px(64.0)),
        };
        let window = cx
            .update(|cx| {
                register_input_keybindings(cx);
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            StudioTextInput::new(
                                "test-single-line",
                                "Type here",
                                StudioTheme::basalt_dark(),
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open input window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let input = window.root(&mut vcx).expect("input root");
        let long_token = "x".repeat(200);
        vcx.update(|window, cx| {
            input.update(cx, |s, cx| {
                s.set_value(long_token.clone(), cx);
                s.focus(window, cx);
            });
        });
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        input.read_with(&vcx, |s, _| {
            assert!(
                f32::from(s.scroll_x) > 0.0,
                "expected horizontal scroll-to-caret > 0 for 200-char token, got {:?}",
                s.scroll_x
            );
            let b = s.last_bounds.expect("input bounds");
            assert!(
                f32::from(b.size.width) <= 160.0,
                "input width overflowed viewport: {:?}",
                b.size.width
            );
            assert!(
                f32::from(b.size.height) <= 32.0,
                "single-line input wrapped vertically: {:?}",
                b.size.height
            );
        });

        // Moving caret to start resets horizontal scroll back to 0.
        vcx.update(|window, cx| {
            input.update(cx, |s, cx| s.home(&InputHome, window, cx));
        });
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        input.read_with(&vcx, |s, _| {
            assert!(
                f32::from(s.scroll_x) <= 0.5,
                "expected scroll_x near 0 after Home, got {:?}",
                s.scroll_x
            );
        });
    }

    #[test]
    fn cleavage_shear_cadence_and_travel_match_spec() {
        // Rest at start and end of cycle
        assert_eq!(cleavage_shear_factor(0.0), 0.0);
        assert_eq!(cleavage_shear_factor(0.72), 0.0);
        assert_eq!(cleavage_shear_factor(0.95), 0.0);

        // Ease-out opening strictly increasing over 0.00..0.28
        let f_mid_open = cleavage_shear_factor(0.14);
        assert!(f_mid_open > 0.5 && f_mid_open < 1.0, "got {f_mid_open}");

        // Crisp mechanical hold over 0.28..0.45
        assert_eq!(cleavage_shear_factor(0.28), 1.0);
        assert_eq!(cleavage_shear_factor(0.36), 1.0);
        assert_eq!(cleavage_shear_factor(0.449), 1.0);

        // Weighted ease-in-out snap shut over 0.45..0.72
        let f_mid_close = cleavage_shear_factor(0.585);
        assert!((f_mid_close - 0.5).abs() < 0.02, "got {f_mid_close}");

        // Proportional travel matches 0.8px @ 16px and 1.5px @ 24-28px
        assert!((shear_travel_px(16.0) - 0.8).abs() < 1e-5);
        assert!((shear_travel_px(24.0) - 1.5).abs() < 1e-5);
        assert!((shear_travel_px(28.0) - 1.5).abs() < 1e-5);
        assert!(shear_travel_px(20.0) > 0.8 && shear_travel_px(20.0) < 1.5);
    }

    #[test]
    fn monolith_palette_maintains_contrast_across_all_mineral_themes() {
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            let working = monolith_palette(t, MonolithState::Working);
            let stopped = monolith_palette(t, MonolithState::Stopped);

            // Alabaster daylight includes a 1px hairline on the pale half.
            assert_eq!(
                working.right_hairline.is_some(),
                variant == ThemeVariant::AlabasterDaylight
            );
            // Non-working state renders a locked muted amber seam without lifting luminance.
            assert_eq!(stopped.seam_rest, stopped.seam_peak);
            assert!(stopped.seam_rest.a < working.seam_peak.a);

            // Pyrite seam reads clearly inside the dark cleavage channel.
            let seam_contrast = StudioTheme::contrast_ratio(
                RgbOpaque::opaque(working.seam_peak),
                working.channel_core,
            );
            assert!(
                seam_contrast >= 4.5,
                "{variant:?}: seam contrast {seam_contrast:.2} < 4.5"
            );
        }
    }

    struct RgbOpaque;
    impl RgbOpaque {
        fn opaque(c: Rgba) -> Rgba {
            Rgba { a: 1.0, ..c }
        }
    }

    #[gpui::test]
    async fn monolith_indicator_renders_across_sizes_themes_and_states(
        cx: &mut gpui::TestAppContext,
    ) {
        let viewport = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(320.0), px(220.0)),
        };

        for reduce_motion in [false, true] {
            let window = cx
                .update(move |cx| {
                    cx.set_reduce_motion(reduce_motion);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(viewport)),
                            ..Default::default()
                        },
                        move |_, cx| cx.new(move |_| MonolithHarness { reduce_motion }),
                    )
                })
                .await
                .expect("open monolith harness window");

            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            vcx.draw(point(px(0.0), px(0.0)), viewport.size, |_, _| div());

            let bounds =
                MONOLITH_TEST_BOUNDS.with(|slot| slot.borrow_mut().take().unwrap_or_default());
            assert_eq!(
                bounds.len(),
                ThemeVariant::ALL.len() * 2 * 4,
                "expected bounds for every theme x size x state combination (reduce_motion={reduce_motion})"
            );
            for (label, b, expected_px) in bounds {
                assert!(
                    (f32::from(b.size.width) - expected_px).abs() <= 0.5,
                    "{label}: width {:?} overflowed expected {expected_px}",
                    b.size.width
                );
                assert!(
                    (f32::from(b.size.height) - expected_px).abs() <= 0.5,
                    "{label}: height {:?} overflowed expected {expected_px}",
                    b.size.height
                );
            }
        }
    }

    #[test]
    fn reduce_motion_suppresses_monolith_popover_and_todo_pulse_animations() {
        assert!(MonolithIndicator::is_animating(
            MonolithState::Working,
            false
        ));
        assert!(!MonolithIndicator::is_animating(
            MonolithState::Working,
            true
        ));
        assert!(!MonolithIndicator::is_animating(
            MonolithState::Paused,
            false
        ));
        assert!(!MonolithIndicator::is_animating(
            MonolithState::Stopped,
            false
        ));
        assert!(!MonolithIndicator::is_animating(
            MonolithState::Failed,
            false
        ));

        assert!(StudioPopover::should_animate(false));
        assert!(!StudioPopover::should_animate(true));

        let telemetry = crate::ui::motion::FrameTelemetry::new();
        assert_eq!(telemetry.active_animations(), 0);
        let todo_active = crate::inspector_pane::todo_row_is_animating(
            skarn_protocol::TodoStatusDto::InProgress,
            true,
            true,
        );
        assert!(!todo_active);
        telemetry.set_todo_pulse_active(usize::from(todo_active));
        telemetry.set_inspector_active(usize::from(MonolithIndicator::is_animating(
            MonolithState::Working,
            true,
        )));
        telemetry.set_composer_active(usize::from(StudioPopover::should_animate(true)));
        assert_eq!(telemetry.active_animations(), 0);

        assert!(crate::inspector_pane::todo_row_is_animating(
            skarn_protocol::TodoStatusDto::InProgress,
            true,
            false,
        ));
        assert!(!crate::inspector_pane::todo_row_is_animating(
            skarn_protocol::TodoStatusDto::Completed,
            true,
            false,
        ));
    }

    #[gpui::test]
    async fn studio_callout_and_toggle_row_never_collapse_or_clip_at_narrow_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        let viewport = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(520.0), px(1600.0)),
        };
        let widths = [240.0_f32, 260.0, 280.0, 320.0, 360.0];
        let window = cx
            .update(move |cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(viewport)),
                        ..Default::default()
                    },
                    move |_, cx| cx.new(move |_| NarrowPrimitivesHarness { widths }),
                )
            })
            .await
            .expect("open narrow primitives harness window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        begin_row_bounds_capture();
        vcx.draw(point(px(0.0), px(0.0)), viewport.size, |_, _| div());
        let rows = take_row_bounds_capture();
        assert_eq!(
            rows.len(),
            widths.len() * 2,
            "expected StudioCallout + StudioToggleRow measurements for every width"
        );

        let eps = 0.5_f32;
        for (i, w) in widths.iter().copied().enumerate() {
            let callout = &rows[i * 2];
            let card = callout.card.expect("callout card bounds");
            let text_col = callout.text_col.expect("callout text_col bounds");
            let action = callout.action.expect("callout action bounds");
            assert!(
                f32::from(card.size.width) <= w + eps,
                "callout@{w}: card width {:?} overflowed container",
                card.size.width
            );
            assert!(
                f32::from(text_col.size.width) >= w - 72.0,
                "callout@{w}: text column crushed to {:?} (expected readable width >= {})",
                text_col.size.width,
                w - 72.0
            );
            assert!(
                f32::from(action.top()) >= f32::from(text_col.bottom()) - 1.0,
                "callout@{w}: expected action {:?} stacked below text_col {:?}",
                action,
                text_col
            );
            assert!(
                f32::from(card.bottom()) >= f32::from(action.bottom()) - eps
                    && f32::from(card.bottom()) >= f32::from(text_col.bottom()) - eps,
                "callout@{w}: vertical clip detected (card={card:?}, text={text_col:?}, action={action:?})"
            );

            let toggle = &rows[i * 2 + 1];
            let tcard = toggle.card.expect("toggle card bounds");
            let ttext = toggle.text_col.expect("toggle text_col bounds");
            let tact = toggle.action.expect("toggle action bounds");
            assert!(
                f32::from(tcard.size.width) <= w + eps,
                "toggle@{w}: card width {:?} overflowed container",
                tcard.size.width
            );
            assert!(
                f32::from(ttext.size.width) >= 136.0,
                "toggle@{w}: text column crushed to {:?}",
                ttext.size.width
            );
            let horiz_clear = f32::from(ttext.right()) <= f32::from(tact.left()) + eps;
            let vert_clear = f32::from(ttext.bottom()) <= f32::from(tact.top()) + eps;
            assert!(
                horiz_clear || vert_clear,
                "toggle@{w}: text_col {ttext:?} overlapped action {tact:?}"
            );
            assert!(
                f32::from(tcard.bottom()) >= f32::from(tact.bottom()) - eps
                    && f32::from(tcard.bottom()) >= f32::from(ttext.bottom()) - eps,
                "toggle@{w}: vertical clip detected (card={tcard:?}, text={ttext:?}, action={tact:?})"
            );
        }
    }

    struct NarrowPrimitivesHarness {
        widths: [f32; 5],
    }

    impl Render for NarrowPrimitivesHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let t = StudioTheme::basalt_dark();
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .children(self.widths.into_iter().map(|w| {
                    let wi = w as u32;
                    div()
                        .w(px(w))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .child(StudioCallout::render(
                            t,
                            CalloutTone::Info,
                            "No project open — open a folder to edit files",
                            Some(
                                "Scratch mode stays active for chat, web research, and planning."
                                    .into(),
                            ),
                            Some(
                                StudioButton::new(
                                    SharedString::from(format!("narrow-open-{wi}")),
                                    "Open Folder…",
                                    t,
                                    ButtonVariant::Hairline,
                                    Some(StudioIcon::Folder),
                                    false,
                                )
                                .into_any_element(),
                            ),
                        ))
                        .child(StudioToggleRow::render(
                            t,
                            StudioIcon::Shield,
                            t.pyrite,
                            t.grid_minor,
                            "Check automatically on startup",
                            "Notify when a newer version is published on GitHub Releases.",
                            StudioButton::new(
                                SharedString::from(format!("narrow-toggle-{wi}")),
                                "Enabled",
                                t,
                                ButtonVariant::Accent,
                                None,
                                false,
                            )
                            .into_any_element(),
                        ))
                }))
        }
    }

    type MonolithBoundRecord = (String, Bounds<Pixels>, f32);

    thread_local! {
        static MONOLITH_TEST_BOUNDS: std::cell::RefCell<Option<Vec<MonolithBoundRecord>>> =
            const { std::cell::RefCell::new(None) };
    }

    struct MonolithHarness {
        reduce_motion: bool,
    }

    impl Render for MonolithHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            MONOLITH_TEST_BOUNDS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
            let states = [
                ("working", MonolithState::Working),
                ("paused", MonolithState::Paused),
                ("stopped", MonolithState::Stopped),
                ("failed", MonolithState::Failed),
            ];
            div().size_full().flex().flex_col().gap(px(4.0)).children(
                ThemeVariant::ALL.into_iter().map(|variant| {
                    let theme = variant.palette();
                    let rm = self.reduce_motion;
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .bg(theme.ground)
                        .children([16.0_f32, 24.0_f32].into_iter().flat_map(|sz| {
                            states.into_iter().map(move |(state_name, state)| {
                                let label = format!(
                                    "{}-{}-{state_name}-rm{rm}",
                                    variant.settings_key(),
                                    sz as u32
                                );
                                let probe_label = label.clone();
                                div()
                                    .relative()
                                    .w(px(sz))
                                    .h(px(sz))
                                    .flex_shrink_0()
                                    .child(MonolithIndicator::render(label, theme, sz, state, rm))
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                MONOLITH_TEST_BOUNDS.with(|slot| {
                                                    if let Some(list) = slot.borrow_mut().as_mut() {
                                                        list.push((
                                                            probe_label.clone(),
                                                            bounds,
                                                            sz,
                                                        ));
                                                    }
                                                });
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full(),
                                    )
                            })
                        }))
                }),
            )
        }
    }
}
