//! Studio v3 Standalone Agents Left Navigation Rail (`260px`, collapsible).
//!
//! Displays `+ New Session` (`Ctrl+N`), project-grouped sessions, and
//! Antigravity-clean single-line session rows:
//! - 14px single mutually exclusive leading status indicator (`NeedsApproval > Working > Error > Unread > Idle`)
//! - readable truncated title
//! - muted tabular relative timestamp
//! - calm active highlight with `2px` Pyrite left accent

use std::collections::HashSet;

use gpui::{div, prelude::*, px, Context, Entity, FontWeight, Render, SharedString, Window};
use skarn_protocol::SessionId;

use crate::runtime_bridge::{ProjectGroupView, RuntimeBridge, SessionRowView, SidebarStatus};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_PILL, RADIUS_SM, SIDEBAR_ACCENT_PX,
    SIDEBAR_WIDTH_PX,
};

pub struct SidebarView {
    bridge: Entity<RuntimeBridge>,
    theme: StudioTheme,
    collapsed_groups: HashSet<String>,
}

impl SidebarView {
    pub fn new(bridge: Entity<RuntimeBridge>, theme: StudioTheme, cx: &mut Context<Self>) -> Self {
        cx.observe(&bridge, |_, _, cx| cx.notify()).detach();
        Self {
            bridge,
            theme,
            collapsed_groups: HashSet::new(),
        }
    }

    /// Fixed 14px leading status slot — strictly mutually exclusive glyphs, zero bordered pills.
    fn render_status_slot(&self, status: SidebarStatus) -> impl IntoElement {
        let t = self.theme;
        let slot = div()
            .w(px(14.0))
            .h(px(14.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center();

        match status {
            SidebarStatus::NeedsApproval => slot
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.warn)
                .child("▲"),
            SidebarStatus::Working => slot
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.pyrite)
                .child("◌"),
            SidebarStatus::Error => slot
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.err)
                .child("!"),
            SidebarStatus::Unread => slot.child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(t.pyrite),
            ),
            SidebarStatus::Idle => slot,
        }
    }

    fn render_session_row(
        &self,
        row: &SessionRowView,
        active_session_id: Option<&SessionId>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let is_active = active_session_id == Some(&row.session_id);
        let sid = row.session_id.clone();

        div()
            .id(SharedString::from(format!(
                "sidebar-session-row-{}",
                sid.as_str()
            )))
            .h(px(30.0))
            .w_full()
            .px(px(6.0))
            .rounded(px(RADIUS_SM))
            .bg(if is_active { t.elevated } else { t.surface })
            .hover(|s| {
                if is_active {
                    s.bg(t.elevated)
                } else {
                    s.bg(t.faint)
                }
            })
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(6.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                let target = sid.clone();
                this.bridge.update(cx, |b, cx| b.switch_session(target, cx));
            }))
            // 2px Pyrite left accent for active session
            .child(
                div()
                    .w(px(SIDEBAR_ACCENT_PX))
                    .h(px(16.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(if is_active {
                        t.pyrite
                    } else {
                        t.surface.alpha(0.0)
                    })
                    .flex_shrink_0(),
            )
            // 14px mutually exclusive leading status slot
            .child(self.render_status_slot(row.status))
            // Single-line truncated session title
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(if is_active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_active {
                        t.ink_bright
                    } else {
                        t.ink_primary
                    })
                    .child(row.title.clone()),
            )
            // Muted tabular relative timestamp
            .when_some(row.relative_time.clone(), |el, rel| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .font_family(FONT_MONO)
                        .font_features(tabular_nums())
                        .text_size(px(11.0))
                        .text_color(t.ink_muted)
                        .child(rel),
                )
            })
    }

    fn render_project_group(
        &self,
        group: &ProjectGroupView,
        active_session_id: Option<&SessionId>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let is_collapsed = self.collapsed_groups.contains(&group.key);
        let group_key = group.key.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .id(SharedString::from(format!(
                        "sidebar-group-toggle-{}",
                        group.key
                    )))
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(RADIUS_2))
                    .hover(|s| s.bg(t.faint))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.collapsed_groups.contains(&group_key) {
                            this.collapsed_groups.remove(&group_key);
                        } else {
                            this.collapsed_groups.insert(group_key.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(t.ink_muted)
                                    .child(if is_collapsed { "▸" } else { "▾" }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if group.is_active_project {
                                        t.ink_primary
                                    } else {
                                        t.ink_secondary
                                    })
                                    .child(group.label.clone()),
                            )
                            .when(group.is_active_project, |el| {
                                el.child(
                                    div()
                                        .w(px(5.0))
                                        .h(px(5.0))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(t.ok)
                                        .flex_shrink_0(),
                                )
                            }),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(10.5))
                            .text_color(t.ink_muted)
                            .child(group.sessions.len().to_string()),
                    ),
            )
            .when(!is_collapsed, |el| {
                el.children(
                    group
                        .sessions
                        .iter()
                        .map(|row| self.render_session_row(row, active_session_id, cx)),
                )
            })
    }
}

impl Render for SidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let (groups, active_session_id, workspace_name) = self.bridge.read_with(cx, |b, _| {
            (
                b.project_groups(),
                b.active_session_id.clone(),
                b.bootstrap.workspace.display_name.clone(),
            )
        });

        div()
            .id("agents-sidebar-rail")
            .w(px(SIDEBAR_WIDTH_PX))
            .h_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.grid_major)
            .flex()
            .flex_col()
            .p(px(10.0))
            .gap(px(10.0))
            // + New Session CTA (Ctrl+N)
            .child(
                div()
                    .id("sidebar-new-session")
                    .h(px(32.0))
                    .px(px(10.0))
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
                            .gap(px(8.0))
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_bright)
                            .child(
                                div()
                                    .text_color(t.pyrite)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("+"),
                            )
                            .child("New Session"),
                    )
                    .child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_2))
                            .bg(t.surface)
                            .border_1()
                            .border_color(t.grid_minor)
                            .font_family(FONT_MONO)
                            .text_size(px(10.0))
                            .text_color(t.ink_muted)
                            .child("Ctrl+N"),
                    ),
            )
            // Sessions section eyebrow
            .child(
                div()
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("SESSIONS"),
                    )
                    .child(
                        div()
                            .max_w(px(140.0))
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(10.0))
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
                    .gap(px(8.0))
                    .when(groups.is_empty(), |el| {
                        el.child(
                            div()
                                .px(px(8.0))
                                .py(px(12.0))
                                .text_size(px(12.0))
                                .text_color(t.ink_muted)
                                .child("No sessions yet"),
                        )
                    })
                    .children(groups.iter().map(|group| {
                        self.render_project_group(group, active_session_id.as_ref(), cx)
                    })),
            )
    }
}
