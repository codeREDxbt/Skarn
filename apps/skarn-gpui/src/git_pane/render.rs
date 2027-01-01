use gpui::{div, prelude::*, px, Context, FontWeight, Render, SharedString, Window};

use crate::theme::{
    tabular_nums, DRAWER_HEADER_H, FONT_MONO, RADIUS_1, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3,
    TYPE_BADGE, TYPE_META,
};
use crate::ui::{
    icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioEmptyState, StudioIcon,
    ICON_SM, ICON_XS,
};

use super::sections::GitSectionKind;
use super::{group_git_entries, GitPaneView};

impl Render for GitPaneView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, is_scratch, is_repo, branch, grouped, feedback, git_op_in_flight, total_changes) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.theme(),
                    b.is_scratch_mode(),
                    b.git_is_repo,
                    b.git_branch.clone(),
                    group_git_entries(&b.git_entries),
                    b.git_feedback.clone(),
                    b.git_op_in_flight,
                    b.git_entries.len(),
                )
            });

        let staged_count = grouped.staged.len();
        let can_commit =
            staged_count > 0 && !self.commit_msg.trim().is_empty() && !git_op_in_flight;
        let can_inspector_commit = !self.commit_msg.trim().is_empty() && !git_op_in_flight;
        let is_clean = grouped.staged.is_empty()
            && grouped.worktree.is_empty()
            && grouped.untracked.is_empty();
        let show_top_commit_box = is_repo && !self.open_in_agents_drawer;
        let show_inspector_commit_bar = self.open_in_agents_drawer && is_repo && !is_clean;
        let commit_expanded = self.commit_bar_expanded;

        div()
            .id("git-pane")
            .size_full()
            .bg(t.surface)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Branch utility header
            .child(
                div()
                    .h(px(DRAWER_HEADER_H))
                    .px(px(SPACE_2))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .flex_1()
                            .child(icon(StudioIcon::GitBranch, ICON_SM, t.pyrite))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_bright)
                                    .child(branch.unwrap_or_else(|| "No repo".to_string())),
                            ),
                    )
                    .child(
                        StudioButton::icon_only(
                            "git-refresh-btn",
                            t,
                            StudioIcon::Refresh,
                            22.0,
                            t.ink_muted,
                            t.surface_hover,
                        )
                        .tooltip(crate::ui::studio_tooltip(t, "Refresh Git status"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.refresh_git(cx));
                        })),
                    ),
            )
            .when(show_top_commit_box, |col| {
                col.child(
                    div()
                        .p(px(SPACE_2))
                        .flex_shrink_0()
                        .border_b_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .child(self.commit_input.clone())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_2))
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .font_features(tabular_nums())
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child(format!("{staged_count} staged")),
                                )
                                .child(
                                    StudioButton::new(
                                        "git-commit-btn",
                                        "Commit",
                                        t,
                                        ButtonVariant::Accent,
                                        Some(StudioIcon::Check),
                                        !can_commit,
                                    )
                                    .h(px(24.0))
                                    .px(px(SPACE_3))
                                    .rounded(px(RADIUS_SM))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.try_commit(cx);
                                        },
                                    )),
                                ),
                        ),
                )
            })
            .when_some(feedback, |col, fb| {
                let (tone, text) = match fb {
                    Ok(ok) => (CalloutTone::Ok, ok),
                    Err(err) => (CalloutTone::Error, err),
                };
                col.child(
                    div()
                        .p(px(SPACE_2))
                        .flex_shrink_0()
                        .child(StudioCallout::render(
                            t,
                            tone,
                            SharedString::from(text),
                            None,
                            None,
                        )),
                )
            })
            .child(if is_scratch {
                div()
                    .id("git-empty-callout-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .min_w_0()
                    .overflow_y_scroll()
                    .p(px(SPACE_3))
                    .child(StudioCallout::render(
                        t,
                        CalloutTone::Info,
                        "No project open — open a folder to edit files",
                        Some("Git status, staging, and diffs require an attached folder.".into()),
                        Some(
                            StudioButton::new(
                                "git-empty-open-btn",
                                "Open Folder…",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Folder),
                                false,
                            )
                            .h(px(26.0))
                            .px(px(SPACE_2))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.prompt_open_folder(cx));
                            }))
                            .into_any_element(),
                        ),
                    ))
                    .into_any_element()
            } else if !is_repo {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(StudioEmptyState::render(
                        t,
                        StudioIcon::GitBranch,
                        "Not a git repository",
                        "Open a folder initialized with Git to inspect changes.",
                        None,
                    ))
                    .into_any_element()
            } else if is_clean {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(StudioEmptyState::render(
                        t,
                        StudioIcon::Check,
                        "Working tree clean",
                        "No staged, modified, or untracked files.",
                        None,
                    ))
                    .into_any_element()
            } else {
                let staged_sec = self.render_section(
                    "STAGED CHANGES",
                    grouped.staged,
                    GitSectionKind::Staged,
                    t,
                    cx,
                );
                let wt_sec = self.render_section(
                    "CHANGES",
                    grouped.worktree,
                    GitSectionKind::Worktree,
                    t,
                    cx,
                );
                let untracked_sec = self.render_section(
                    "UNTRACKED",
                    grouped.untracked,
                    GitSectionKind::Untracked,
                    t,
                    cx,
                );
                div()
                    .id("git-pane-sections")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(SPACE_2))
                    .when_some(staged_sec, |c, s| c.child(s))
                    .when_some(wt_sec, |c, s| c.child(s))
                    .when_some(untracked_sec, |c, s| c.child(s))
                    .when_some(self.context_menu.clone(), |c, menu| c.child(menu))
                    .into_any_element()
            })
            .when(show_inspector_commit_bar, |col| {
                let scope_label = if staged_count > 0 {
                    format!("{staged_count} staged")
                } else if total_changes == 1 {
                    "1 file · stages all".to_string()
                } else {
                    format!("{total_changes} files · stages all")
                };
                col.child(
                    div()
                        .id("inspector-changes-commit-bar")
                        .debug_selector(|| "inspector-changes-commit-bar".to_string())
                        .w_full()
                        .flex_shrink_0()
                        .border_t_1()
                        .border_color(t.grid_minor)
                        .bg(t.surface)
                        .px(px(SPACE_2))
                        .py(px(SPACE_2))
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .id("inspector-changes-commit-toggle")
                                .h(px(20.0))
                                .rounded(px(RADIUS_1))
                                .hover(|s| s.bg(t.surface_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_2))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.commit_bar_expanded = !this.commit_bar_expanded;
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .min_w_0()
                                        .child(icon(
                                            if commit_expanded {
                                                StudioIcon::ChevronDown
                                            } else {
                                                StudioIcon::ChevronRight
                                            },
                                            ICON_XS,
                                            t.ink_muted,
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(TYPE_META))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.ink_primary)
                                                .child("Commit changes"),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(FONT_MONO)
                                        .font_features(tabular_nums())
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child(scope_label),
                                ),
                        )
                        .when(commit_expanded, |bar| {
                            bar.child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .debug_selector(|| {
                                                "inspector-changes-commit-input".to_string()
                                            })
                                            .child(self.commit_input.clone()),
                                    )
                                    .child(
                                        StudioButton::new(
                                            "inspector-changes-commit-btn",
                                            if git_op_in_flight {
                                                "Committing…"
                                            } else {
                                                "Commit"
                                            },
                                            t,
                                            ButtonVariant::Hairline,
                                            None,
                                            !can_inspector_commit,
                                        )
                                        .debug_selector(|| {
                                            "inspector-changes-commit-btn".to_string()
                                        })
                                        .when(can_inspector_commit, |btn| {
                                            btn.border_color(t.pyrite).text_color(t.pyrite)
                                        })
                                        .h(px(26.0))
                                        .px(px(SPACE_3))
                                        .rounded(px(RADIUS_SM))
                                        .flex_shrink_0()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.try_commit(cx);
                                            }),
                                        ),
                                    ),
                            )
                        }),
                )
            })
    }
}
