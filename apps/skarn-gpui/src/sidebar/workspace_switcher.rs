use gpui::{div, prelude::*, px, Anchor, Context, FontWeight};

use crate::theme::{
    StudioTheme, FONT_MONO, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF, TYPE_BADGE,
    TYPE_META, TYPE_UI,
};
use crate::ui::{icon, StudioEyebrow, StudioIcon, StudioKeycap, StudioPopover, ICON_SM, ICON_XS};

use super::SidebarView;

impl SidebarView {
    pub(super) fn render_workspace_switcher(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (active_project, recent) = self.bridge.read_with(cx, |b, _| {
            (b.active_project(), b.recent_workspace_entries())
        });
        let open = self.workspace_menu_open;
        let is_scratch = active_project.is_none();
        let is_git_repo = active_project.as_ref().is_some_and(|p| p.is_git_repo);
        let ws_name = active_project
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Scratch · No Project".to_string());
        let ws_branch = active_project.as_ref().and_then(|p| p.branch.clone());

        let reduce_motion = cx.reduce_motion();
        let trigger = div()
            .id("sidebar-workspace-switcher-btn")
            .w_full()
            .h(px(30.0))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(if open { t.surface_active } else { t.elevated })
            .border_1()
            .border_color(if open { t.pyrite } else { t.grid_minor })
            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .on_click(cx.listener(|this, _, _, cx| {
                this.workspace_menu_open = !this.workspace_menu_open;
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(
                        StudioIcon::Folder,
                        ICON_SM,
                        if is_scratch { t.ink_muted } else { t.pyrite },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(TYPE_UI))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_scratch {
                                t.ink_secondary
                            } else {
                                t.ink_bright
                            })
                            .child(ws_name),
                    )
                    .when_some(ws_branch, |row, branch| {
                        row.child(
                            div()
                                .max_w(px(68.0))
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(branch),
                        )
                    }),
            )
            .child(icon(
                if open {
                    StudioIcon::ChevronUp
                } else {
                    StudioIcon::ChevronDown
                },
                ICON_XS,
                t.ink_muted,
            ))
            .into_any_element();

        let body = open.then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_HALF))
                .child(
                    div()
                        .id("sidebar-ws-open-folder")
                        .h(px(28.0))
                        .px(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace_menu_open = false;
                            this.bridge.update(cx, |b, cx| b.prompt_open_folder(cx));
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .text_size(px(TYPE_UI))
                                .text_color(t.ink_bright)
                                .child(icon(StudioIcon::Folder, ICON_SM, t.pyrite))
                                .child("Open Folder…"),
                        )
                        .child(StudioKeycap::render(t, "Ctrl+Shift+O")),
                )
                .when(is_git_repo, |col| {
                    col.child(
                        div()
                            .id("sidebar-ws-new-worktree")
                            .h(px(28.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.workspace_menu_open = false;
                                this.bridge
                                    .update(cx, |b, cx| b.new_session_in_worktree(cx));
                                cx.notify();
                            }))
                            .child(icon(StudioIcon::GitBranch, ICON_SM, t.ink_secondary))
                            .child("New Session in Worktree"),
                    )
                })
                .when(!recent.is_empty(), |col| {
                    col.child(
                        div()
                            .h(px(1.0))
                            .mx(px(SPACE_2))
                            .my(px(SPACE_1))
                            .bg(t.grid_minor),
                    )
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .pb(px(SPACE_HALF))
                            .child(StudioEyebrow::render(t, "Recent Projects")),
                    )
                    .children(recent.into_iter().take(6).enumerate().map(|(i, proj)| {
                        let target_path = proj.path.clone();
                        div()
                            .id(("sidebar-ws-recent", i))
                            .min_h(px(36.0))
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .rounded(px(RADIUS_SM))
                            .bg(if proj.is_active {
                                t.surface_active
                            } else {
                                t.surface_floating
                            })
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.workspace_menu_open = false;
                                this.bridge.update(cx, |b, cx| {
                                    b.open_folder_at(target_path.clone(), cx);
                                });
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(TYPE_META))
                                            .text_color(if proj.is_active {
                                                t.ink_bright
                                            } else {
                                                t.ink_primary
                                            })
                                            .child(proj.name),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_muted)
                                            .child(proj.path),
                                    ),
                            )
                            .when(proj.is_active, |row| {
                                row.child(icon(StudioIcon::Check, ICON_SM, t.pyrite))
                            })
                    }))
                })
                .when(!is_scratch, |col| {
                    col.child(
                        div()
                            .h(px(1.0))
                            .mx(px(SPACE_2))
                            .my(px(SPACE_1))
                            .bg(t.grid_minor),
                    )
                    .child(
                        div()
                            .id("sidebar-ws-close-project")
                            .h(px(28.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.workspace_menu_open = false;
                                this.bridge.update(cx, |b, cx| b.close_project(cx));
                                cx.notify();
                            }))
                            .child(icon(StudioIcon::Close, ICON_SM, t.ink_muted))
                            .child("Close Project"),
                    )
                })
                .into_any_element()
        });

        let weak_self = cx.entity().downgrade();
        div()
            .flex_shrink_0()
            .px(px(SPACE_3))
            .pt(px(SPACE_2))
            .pb(px(SPACE_1))
            .child(StudioPopover::render_anchored_trigger(
                "sidebar-workspace-switcher",
                "sidebar-workspace-popover",
                t,
                Anchor::TopLeft,
                4.0,
                240.0,
                open,
                reduce_motion,
                trigger,
                self.workspace_trigger_bounds.clone(),
                None,
                body,
                move |_, cx| {
                    let _ = weak_self.update(cx, |this, cx| {
                        this.close_workspace_menu(cx);
                    });
                },
            ))
    }
}
