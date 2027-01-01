use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, MouseButton};

use super::{EditorWindow, ResizeDrag};
use crate::runtime_bridge::{BottomDockTab, EditorLeftTab};
use crate::theme::{
    tabular_nums, StudioTheme, DRAWER_HEADER_H, FONT_MONO, PANE_HEADER_H, RADIUS_1, RADIUS_SM,
    SPACE_1, SPACE_2, TYPE_BADGE, TYPE_META,
};
use crate::ui::{icon, StudioButton, StudioIcon, ICON_SM};

impl EditorWindow {
    pub(super) fn render_left_sidebar(
        &self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (tab, width_px, changed_count) = self.bridge.read_with(cx, |b, _| {
            (
                b.editor_left_tab,
                b.editor_left_width_px,
                b.git_entries.len(),
            )
        });

        div()
            .w(px(width_px))
            .h_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Tabbed rail switching cleanly between Files & Changes
            .child(
                div()
                    .h(px(PANE_HEADER_H))
                    .flex_shrink_0()
                    .px(px(SPACE_2))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(self.left_tab_btn(
                        "left-tab-files",
                        "Files",
                        StudioIcon::Files,
                        None,
                        tab == EditorLeftTab::Files,
                        EditorLeftTab::Files,
                        t,
                        cx,
                    ))
                    .child(self.left_tab_btn(
                        "left-tab-changes",
                        "Changes",
                        StudioIcon::Diff,
                        (changed_count > 0).then_some(changed_count),
                        tab == EditorLeftTab::Changes,
                        EditorLeftTab::Changes,
                        t,
                        cx,
                    )),
            )
            .child(div().flex_1().min_h_0().w_full().child(match tab {
                EditorLeftTab::Files => self.explorer.clone().into_any_element(),
                EditorLeftTab::Changes => self.git_pane.clone().into_any_element(),
            }))
    }

    #[allow(clippy::too_many_arguments)]
    fn left_tab_btn(
        &self,
        id: &'static str,
        label: &'static str,
        icon_kind: StudioIcon,
        badge: Option<usize>,
        active: bool,
        target: EditorLeftTab,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .flex_1()
            .h(px(24.0))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(if active {
                t.elevated
            } else {
                t.surface.alpha(0.0)
            })
            .border_1()
            .border_color(if active {
                t.grid_minor
            } else {
                t.surface.alpha(0.0)
            })
            .hover(|s| s.bg(t.surface_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(SPACE_1))
            .text_size(px(TYPE_META))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if active { t.ink_bright } else { t.ink_muted })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bridge
                    .update(cx, |b, cx| b.set_editor_left_tab(target, cx));
            }))
            .child(icon(
                icon_kind,
                ICON_SM,
                if active { t.pyrite } else { t.ink_muted },
            ))
            .child(label)
            .when_some(badge, |el, n| {
                el.child(
                    div()
                        .px(px(SPACE_1))
                        .rounded(px(RADIUS_1))
                        .bg(t.tint_accent)
                        .font_family(FONT_MONO)
                        .font_features(tabular_nums())
                        .text_size(px(TYPE_BADGE))
                        .text_color(t.pyrite)
                        .child(n.to_string()),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_bottom_dock(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (active_tab, height_px, term_count, grant_count, wf_count) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.bottom_dock_tab,
                    b.bottom_dock_height_px,
                    b.terminals.len(),
                    b.scoped_grants.len(),
                    b.workflow_runs.len() + b.workflow_approvals.len(),
                )
            });

        let dock_tab = |id: &'static str,
                        label: &'static str,
                        ic: StudioIcon,
                        tab: BottomDockTab,
                        badge: Option<usize>,
                        cx: &mut Context<Self>| {
            let active = active_tab == tab;
            div()
                .id(id)
                .h(px(22.0))
                .px(px(SPACE_2))
                .rounded(px(RADIUS_SM))
                .bg(if active {
                    t.elevated
                } else {
                    t.surface.alpha(0.0)
                })
                .border_1()
                .border_color(if active {
                    t.grid_minor
                } else {
                    t.surface.alpha(0.0)
                })
                .hover(|s| s.bg(t.surface_hover))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .text_size(px(TYPE_META))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active { t.ink_bright } else { t.ink_muted })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.bridge
                        .update(cx, |b, cx| b.open_bottom_dock_tab(tab, cx));
                    if tab == BottomDockTab::Terminal {
                        this.terminal_pane.update(cx, |t, cx| t.focus(window, cx));
                    }
                }))
                .child(icon(
                    ic,
                    ICON_SM,
                    if active { t.pyrite } else { t.ink_muted },
                ))
                .child(label)
                .when_some(badge, |el, n| {
                    el.child(
                        div()
                            .px(px(SPACE_1))
                            .rounded(px(RADIUS_1))
                            .bg(t.tint_accent)
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.pyrite)
                            .child(n.to_string()),
                    )
                })
        };

        let term_tab = dock_tab(
            "bottom-tab-terminal",
            "Terminal",
            StudioIcon::Terminal,
            BottomDockTab::Terminal,
            (term_count > 0).then_some(term_count),
            cx,
        );
        let dec_tab = dock_tab(
            "bottom-tab-decisions",
            "Decisions",
            StudioIcon::Shield,
            BottomDockTab::Decisions,
            (grant_count > 0).then_some(grant_count),
            cx,
        );
        let wf_tab = dock_tab(
            "bottom-tab-workflows",
            "Workflows",
            StudioIcon::Workflow,
            BottomDockTab::Workflows,
            (wf_count > 0).then_some(wf_count),
            cx,
        );

        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .h(px(height_px))
            .bg(t.surface)
            .border_t_1()
            .border_color(t.grid_minor)
            .child(
                div()
                    .id("editor-bottom-resize-handle")
                    .group("editor-bottom-resize-grp")
                    .w_full()
                    .h(px(7.0))
                    .my(px(-3.0))
                    .relative()
                    .flex_shrink_0()
                    .cursor_row_resize()
                    .flex()
                    .items_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                            let h = this.bridge.read(cx).bottom_dock_height_px;
                            this.resize_drag =
                                Some((ResizeDrag::Bottom, f32::from(ev.position.y), h));
                        }),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(1.0))
                            .bg(t.grid_minor)
                            .group_hover("editor-bottom-resize-grp", move |s| s.bg(t.pyrite)),
                    ),
            )
            .child(
                div()
                    .h(px(DRAWER_HEADER_H))
                    .w_full()
                    .flex_shrink_0()
                    .px(px(SPACE_2))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .child(term_tab)
                            .child(dec_tab)
                            .child(wf_tab),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-bottom-dock-close",
                            t,
                            StudioIcon::Close,
                            20.0,
                            t.ink_muted,
                            t.surface_hover,
                        )
                        .tooltip(crate::ui::studio_tooltip(t, "Close bottom dock (Ctrl+J)"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.toggle_bottom_dock(cx));
                        })),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().child(match active_tab {
                BottomDockTab::Terminal => self.terminal_pane.clone().into_any_element(),
                BottomDockTab::Decisions => self.decisions_pane.clone().into_any_element(),
                BottomDockTab::Workflows => self.workflows_pane.clone().into_any_element(),
            }))
    }
}
