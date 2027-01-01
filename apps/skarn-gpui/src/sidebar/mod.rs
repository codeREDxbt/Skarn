//! Studio v3 Standalone Agents Left Navigation Rail (`260px`, collapsible).
//!
//! Features:
//! - `+ New Session` (`Ctrl+N`)
//! - Real-time search input filtering sessions by title or project
//! - Project-grouped Antigravity-clean single-line session rows
//! - Hover/focus row actions revealed cleanly without shrinking idle titles:
//!   - Pin / Unpin
//!   - Inline Rename (`Enter` commit, `Esc` cancel)
//!   - Delete (with safe active-session fallback)

mod session_row;
#[cfg(test)]
mod tests;
mod workspace_switcher;

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{div, prelude::*, px, Bounds, Context, Entity, FontWeight, Pixels, Render, Window};
use skarn_protocol::SessionId;

use crate::runtime_bridge::{
    compute_sidebar_radar, AgentsSidebarTab, RuntimeBridge, SidebarRadarSummary,
};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, PANE_HEADER_H, RADIUS_2, RADIUS_PILL, RADIUS_SM,
    SIDEBAR_WIDTH_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{
    icon, MonolithIndicator, MonolithState, StudioButton, StudioContextMenu, StudioEyebrow,
    StudioIcon, StudioKeycap, StudioTextInput, ICON_MD, ICON_SM,
};
use crate::workflows_pane::WorkflowsPaneView;

/// Pure guard ensuring Pin / Rename / Delete overlay hit-targets are never mounted
/// invisibly on unhovered, unfocused session rows (prevents accidental deletion).
#[inline]
pub(crate) fn show_row_actions(
    hovered: Option<&SessionId>,
    focused: Option<&SessionId>,
    row_id: &SessionId,
) -> bool {
    hovered == Some(row_id) || focused == Some(row_id)
}

pub struct SidebarView {
    bridge: Entity<RuntimeBridge>,
    search_input: Entity<StudioTextInput>,
    workflows_pane: Entity<WorkflowsPaneView>,
    rename_input: Option<Entity<StudioTextInput>>,
    renaming_session_id: Option<SessionId>,
    hovered_session_id: Option<SessionId>,
    focused_session_id: Option<SessionId>,
    collapsed_groups: HashSet<String>,
    workspace_menu_open: bool,
    workspace_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    context_menu: Option<Entity<StudioContextMenu>>,
    animated_width_px: Option<f32>,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl SidebarView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let theme = bridge.read(cx).theme();
        let bridge_for_search = bridge.clone();
        let search_input = cx.new(|cx| {
            StudioTextInput::new("sidebar-search-input", "Search sessions…", theme, cx)
                .with_compact(true)
                .on_change(move |value, _, cx| {
                    let q = value.to_string();
                    bridge_for_search.update(cx, |b, cx| b.set_sidebar_search(q, cx));
                })
        });
        let workflows_pane = cx.new(|cx| WorkflowsPaneView::new(bridge.clone(), true, cx));

        let initial_observer_key = bridge.read(cx).sidebar_observer_key();
        let initial_theme_variant = theme.variant;
        cx.observe(&bridge, |this, bridge, cx| {
            let (key, t) = bridge.read_with(cx, |b, _| (b.sidebar_observer_key(), b.theme()));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.search_input.update(cx, |inp, cx| inp.set_theme(t, cx));
                if let Some(ren) = &this.rename_input {
                    ren.update(cx, |inp, cx| inp.set_theme(t, cx));
                }
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            search_input,
            workflows_pane,
            rename_input: None,
            renaming_session_id: None,
            hovered_session_id: None,
            focused_session_id: None,
            collapsed_groups: HashSet::new(),
            workspace_menu_open: false,
            workspace_trigger_bounds: Rc::new(Cell::new(None)),
            context_menu: None,
            animated_width_px: None,
            last_observer_key: initial_observer_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    /// Override outer rendered clip width during panel open/close spring animation
    /// while keeping inner rail content at full `SIDEBAR_WIDTH_PX` (zero text reflow).
    pub fn set_animated_width(&mut self, width_px: Option<f32>) {
        self.animated_width_px = width_px.map(|w| w.clamp(0.0, SIDEBAR_WIDTH_PX));
    }

    pub fn close_workspace_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.workspace_menu_open {
            self.workspace_menu_open = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    fn render_active_radar(
        &self,
        radar: SidebarRadarSummary,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target = radar.target_session_id.clone();
        let has_approval = radar.needs_approval_count > 0;
        let label = radar.label();

        div()
            .id("sidebar-active-radar")
            .debug_selector(|| "sidebar-active-radar".to_string())
            .h(px(30.0))
            .w_full()
            .flex_shrink_0()
            .px(px(SPACE_3))
            .bg(t.faint)
            .border_t_1()
            .border_color(t.grid_minor)
            .hover(|s| s.bg(t.surface_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .on_click(cx.listener(move |this, _, _, cx| {
                let jump = target.clone();
                this.bridge.update(cx, |b, cx| b.switch_session(jump, cx));
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .min_w_0()
                    .flex_1()
                    .child(if has_approval {
                        div()
                            .w(px(6.5))
                            .h(px(6.5))
                            .flex_shrink_0()
                            .rounded(px(RADIUS_PILL))
                            .bg(t.pyrite)
                            .into_any_element()
                    } else {
                        MonolithIndicator::render(
                            "sidebar-radar-monolith",
                            t,
                            12.0,
                            MonolithState::Working,
                            cx.reduce_motion(),
                        )
                        .into_any_element()
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .font_weight(if has_approval {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if has_approval {
                                t.pyrite
                            } else {
                                t.ink_secondary
                            })
                            .child(label),
                    ),
            )
            .child(icon(StudioIcon::ChevronRight, ICON_SM, t.ink_muted))
    }
}

impl Render for SidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::Sidebar);
        let (
            t,
            groups,
            radar,
            active_session_id,
            workspace_name,
            search_query,
            sidebar_tab,
            live_wf_count,
        ) = self.bridge.read_with(cx, |b, _| {
            let live_wf = b
                .workflow_runs
                .iter()
                .filter(|r| {
                    matches!(
                        r.status,
                        skarn_protocol::WorkflowStatus::Running
                            | skarn_protocol::WorkflowStatus::AwaitingApproval
                    )
                })
                .count()
                + b.workflow_approvals.len();
            let all_groups = b.project_groups();
            let radar = compute_sidebar_radar(&all_groups, b.active_session_id.as_ref());
            (
                b.theme(),
                b.filtered_project_groups(),
                radar,
                b.active_session_id.clone(),
                b.workspace_display_name(),
                b.sidebar_search.clone(),
                b.agents_sidebar_tab,
                live_wf,
            )
        });

        let rail_tab = |id: &'static str,
                        label: &'static str,
                        ic: StudioIcon,
                        tab: AgentsSidebarTab,
                        badge: Option<usize>,
                        cx: &mut Context<Self>| {
            let active = sidebar_tab == tab;
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .overflow_hidden()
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
                .active(|s| s.bg(t.surface_active))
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
                        .update(cx, |b, cx| b.set_agents_sidebar_tab(tab, cx));
                }))
                .child(icon(
                    ic,
                    ICON_SM,
                    if active { t.pyrite } else { t.ink_muted },
                ))
                .child(div().min_w_0().truncate().child(label))
                .when_some(badge, |el, n| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px(px(SPACE_1))
                            .rounded(px(RADIUS_2))
                            .bg(t.tint_accent)
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.pyrite)
                            .child(n.to_string()),
                    )
                })
        };

        let sessions_tab_el = rail_tab(
            "sidebar-tab-sessions",
            "Sessions",
            StudioIcon::Spark,
            AgentsSidebarTab::Sessions,
            None,
            cx,
        );
        let automations_tab_el = rail_tab(
            "sidebar-tab-automations",
            "Automations",
            StudioIcon::Workflow,
            AgentsSidebarTab::Automations,
            (live_wf_count > 0).then_some(live_wf_count),
            cx,
        );

        let outer_w = self.animated_width_px.unwrap_or(SIDEBAR_WIDTH_PX);
        let tab_header = div()
            .h(px(PANE_HEADER_H))
            .flex_shrink_0()
            .px(px(SPACE_2))
            .border_b_1()
            .border_color(t.grid_minor)
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .child(sessions_tab_el)
            .child(automations_tab_el);

        if sidebar_tab == AgentsSidebarTab::Automations {
            return div()
                .id("agents-sidebar-rail")
                .w(px(outer_w))
                .h_full()
                .flex_shrink_0()
                .bg(t.surface)
                .border_r_1()
                .border_color(t.grid_minor)
                .overflow_hidden()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(SIDEBAR_WIDTH_PX))
                        .h_full()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(tab_header)
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .child(self.workflows_pane.clone()),
                        )
                        .when_some(radar, |el, r| el.child(self.render_active_radar(r, t, cx))),
                )
                .into_any_element();
        }

        let inner = div()
            .w(px(SIDEBAR_WIDTH_PX))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(tab_header)
            .child(self.render_workspace_switcher(t, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(SPACE_3))
                    .pb(px(SPACE_3))
                    .pt(px(SPACE_1))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    // + New Session CTA (Ctrl+N)
                    .child(
                        div()
                            .id("sidebar-new-session")
                            .h(px(32.0))
                            .px(px(SPACE_3))
                            .rounded(px(RADIUS_SM))
                            .bg(t.elevated)
                            .border_1()
                            .border_color(t.grid_major)
                            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_intersect))
                            .active(|s| s.bg(t.surface_active))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.new_session(cx));
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .text_size(px(TYPE_UI))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_bright)
                                    .child(icon(StudioIcon::Plus, ICON_MD, t.pyrite))
                                    .child("New Session"),
                            )
                            .child(StudioKeycap::render(t, "Ctrl+N")),
                    )
                    // Compact real-time session search input
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(div().flex_shrink_0().child(icon(
                                StudioIcon::Search,
                                ICON_SM,
                                t.ink_muted,
                            )))
                            .child(div().flex_1().min_w_0().child(self.search_input.clone()))
                            .when(!search_query.is_empty(), |row| {
                                row.child(
                                    StudioButton::icon_only(
                                        "sidebar-search-clear",
                                        t,
                                        StudioIcon::Close,
                                        20.0,
                                        t.ink_muted,
                                        t.surface_hover,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.search_input
                                                .update(cx, |inp, cx| inp.set_value("", cx));
                                            this.bridge.update(cx, |b, cx| {
                                                b.set_sidebar_search(String::new(), cx)
                                            });
                                        },
                                    )),
                                )
                            }),
                    )
                    // Sessions section eyebrow
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .pt(px(SPACE_HALF))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(StudioEyebrow::render(t, "Sessions"))
                            .child(
                                div()
                                    .max_w(px(140.0))
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_muted)
                                    .child(workspace_name),
                            ),
                    )
                    // Project-grouped session list
                    .child(
                        div()
                            .id("sidebar-sessions-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_2))
                            .when(groups.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_3))
                                        .text_size(px(TYPE_UI))
                                        .text_color(t.ink_muted)
                                        .child(if search_query.is_empty() {
                                            "No sessions yet"
                                        } else {
                                            "No matching sessions"
                                        }),
                                )
                            })
                            .children(groups.iter().map(|group| {
                                self.render_project_group(group, active_session_id.as_ref(), t, cx)
                            })),
                    ),
            )
            .when_some(radar, |el, r| el.child(self.render_active_radar(r, t, cx)))
            .when_some(self.context_menu.clone(), |el, menu| el.child(menu));

        div()
            .id("agents-sidebar-rail")
            .w(px(outer_w))
            .h_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.grid_minor)
            .overflow_hidden()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(inner)
            .into_any_element()
    }
}
