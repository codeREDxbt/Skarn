//! Static Studio v3 control and layout primitives: buttons, eyebrows, keycaps,
//! callouts, toggle rows, and empty states.

use gpui::{div, prelude::*, px, AnyElement, Div, ElementId, FontWeight, SharedString, Stateful};

use crate::theme::{
    concentric_radius, lh_ui, tabular_nums, StudioTheme, CONTROL_H_MD, FONT_MONO, FONT_UI,
    RADIUS_MD, RADIUS_SM, SIDEBAR_ACCENT_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_6, SPACE_HALF,
    TYPE_BADGE, TYPE_COMPACT, TYPE_UI,
};
use crate::ui::icons::{icon, StudioIcon, ICON_LG, ICON_MD, ICON_SM};

#[cfg(test)]
use super::tests::cases::{alloc_row_probe, record_row_probe};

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
