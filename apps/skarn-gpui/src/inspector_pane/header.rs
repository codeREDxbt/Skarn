use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, Render, Window};

use crate::runtime_bridge::InspectorTab;
use crate::theme::{
    StudioTheme, CONTROL_H_XS, PANE_HEADER_H, RADIUS_2, RADIUS_SM, SPACE_1, SPACE_2, SPACE_HALF,
    TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{icon, studio_tooltip, ButtonVariant, StudioButton, StudioIcon, ICON_SM};

use super::{overview_count_pill, InspectorPaneView};

struct PaneTooltip {
    text: &'static str,
    t: StudioTheme,
}

impl Render for PaneTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_2))
            .bg(self.t.elevated)
            .border_1()
            .border_color(self.t.grid_major)
            .text_size(px(TYPE_BADGE))
            .text_color(self.t.ink_primary)
            .child(self.text)
    }
}

pub(super) struct HeaderCounts {
    pub(super) running_subagents: usize,
    pub(super) changed_count: usize,
    pub(super) todos_open_count: usize,
    pub(super) running_terminals: usize,
    pub(super) pending_decisions: usize,
    pub(super) running_workflows: usize,
}

impl InspectorPaneView {
    pub(super) fn render_header(
        &self,
        overview_mode: bool,
        active_tab: InspectorTab,
        is_expanded: bool,
        counts: HeaderCounts,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let HeaderCounts {
            running_subagents,
            changed_count,
            todos_open_count,
            running_terminals,
            pending_decisions,
            running_workflows,
        } = counts;
        let right_controls = div()
            .flex()
            .items_center()
            .gap(px(SPACE_HALF))
            .flex_shrink_0()
            .when(
                !overview_mode && active_tab == InspectorTab::Terminal,
                |acts| {
                    acts.child(
                        StudioButton::new(
                            "inspector-terminal-new-btn",
                            "New",
                            t,
                            ButtonVariant::Ghost,
                            Some(StudioIcon::Plus),
                            false,
                        )
                        .debug_selector(|| "inspector-terminal-new-btn".to_string())
                        .h(px(CONTROL_H_XS))
                        .px(px(SPACE_2))
                        .text_size(px(TYPE_META))
                        .tooltip(studio_tooltip(t, "New terminal"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let (cols, rows) = this
                                .bridge
                                .read_with(cx, |b, _| (b.last_terminal_cols, b.last_terminal_rows));
                            this.bridge
                                .update(cx, |b, cx| b.create_terminal(cols, rows, cx));
                            this.terminal_pane.update(cx, |term, cx| {
                                term.focus(window, cx);
                            });
                        })),
                    )
                },
            )
            .child({
                let expand_tooltip = if is_expanded {
                    "Restore pane"
                } else {
                    "Expand pane"
                };
                let expand_icon = if is_expanded {
                    StudioIcon::Minimize2
                } else {
                    StudioIcon::Maximize2
                };
                StudioButton::icon_only(
                    "inspector-expand-btn",
                    t,
                    expand_icon,
                    CONTROL_H_XS,
                    if is_expanded {
                        t.ink_bright
                    } else {
                        t.ink_muted
                    },
                    t.surface_hover,
                )
                .debug_selector(|| "inspector-expand-btn".to_string())
                .when(is_expanded, |b| b.bg(t.surface_hover))
                .tooltip(move |_, cx| {
                    cx.new(|_| PaneTooltip {
                        text: expand_tooltip,
                        t,
                    })
                    .into()
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    let vp_w = f32::from(window.viewport_size().width);
                    this.bridge.update(cx, |b, cx| {
                        b.toggle_inspector_expanded_for_viewport(vp_w, cx);
                    });
                }))
            })
            .child(
                StudioButton::icon_only(
                    "inspector-close-btn",
                    t,
                    StudioIcon::Close,
                    CONTROL_H_XS,
                    t.ink_muted,
                    t.surface_hover,
                )
                .tooltip(studio_tooltip(t, "Close sidebar (Ctrl+Shift+I)"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.bridge.update(cx, |b, cx| b.close_inspector(cx));
                })),
            );

        let left_controls = if overview_mode {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .child(icon(StudioIcon::PanelRight, ICON_SM, t.ink_secondary))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(TYPE_UI))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_bright)
                        .child("Overview"),
                )
                .into_any_element()
        } else {
            let (badge_count, accent_badge, err_badge) = match active_tab {
                InspectorTab::Agents => (running_subagents, running_subagents > 0, false),
                InspectorTab::Tasks => (todos_open_count, false, false),
                InspectorTab::Changes => (changed_count, changed_count > 0, false),
                InspectorTab::Files => (0, false, false),
                InspectorTab::Terminal => (running_terminals, running_terminals > 0, false),
                InspectorTab::Decisions => (pending_decisions, false, pending_decisions > 0),
                InspectorTab::Workflows => (running_workflows, running_workflows > 0, false),
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .id("inspector-back-overview-btn")
                        .debug_selector(|| "inspector-back-overview-btn".to_string())
                        .h(px(CONTROL_H_XS))
                        .px(px(SPACE_1))
                        .rounded(px(RADIUS_SM))
                        .hover(|s| s.bg(t.surface_hover))
                        .active(|s| s.bg(t.surface_active))
                        .cursor_pointer()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_secondary)
                        .tooltip(studio_tooltip(t, "Back to Overview"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge
                                .update(cx, |b, cx| b.open_inspector_overview_mode(cx));
                        }))
                        .child(icon(StudioIcon::ArrowLeft, ICON_SM, t.ink_muted))
                        .child("Overview"),
                )
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(14.0))
                        .flex_shrink_0()
                        .bg(t.grid_minor),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .pl(px(SPACE_1))
                        .text_size(px(TYPE_UI))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_bright)
                        .child(active_tab.label()),
                )
                .when(badge_count > 0, |row| {
                    row.child(overview_count_pill(t, badge_count, accent_badge, err_badge))
                })
                .into_any_element()
        };

        div()
            .id("inspector-tab-bar")
            .h(px(PANE_HEADER_H))
            .w_full()
            .min_w_0()
            .px(px(SPACE_2))
            .flex_shrink_0()
            .border_b_1()
            .border_color(t.grid_minor)
            .bg(t.surface)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .child(left_controls)
            .child(right_controls)
            .into_any_element()
    }
}
