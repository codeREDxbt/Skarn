use std::ops::Range;

use gpui::{
    div, prelude::*, px, uniform_list, Anchor, Context, FontWeight, MouseButton, Render,
    SharedString, Window,
};

use crate::runtime_bridge::{EditorTabKind, FilePreviewMode};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_SM, SIDEBAR_ACCENT_PX, SPACE_1, SPACE_2,
    SPACE_3, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{
    icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioEmptyState, StudioEyebrow,
    StudioIcon, StudioKeycap, StudioPopover, ICON_SM, ICON_XS,
};

use super::{build_git_letter_map, flatten_file_tree, ExplorerInlineOp, ExplorerPaneView};

fn git_badge_color(letter: char, t: StudioTheme) -> gpui::Rgba {
    match letter {
        'M' => t.warn,
        'A' => t.ok,
        'D' => t.err,
        'U' | '?' => t.info,
        'R' => t.pyrite,
        _ => t.ink_muted,
    }
}

impl ExplorerPaneView {
    fn render_workspace_header(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (active_project, recent) = self.bridge.read_with(cx, |b, _| {
            (b.active_project(), b.recent_workspace_entries())
        });
        let open = self.switcher_open;
        let is_scratch = active_project.is_none();
        let is_git_repo = active_project.as_ref().is_some_and(|p| p.is_git_repo);
        let ws_name = active_project
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Scratch · No Project".to_string());

        let reduce_motion = cx.reduce_motion();
        let switcher_trigger = div()
            .id("explorer-folder-switcher-btn")
            .w_full()
            .min_w_0()
            .h(px(24.0))
            .px(px(SPACE_1))
            .rounded(px(RADIUS_2))
            .hover(|s| s.bg(t.surface_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .on_click(cx.listener(|this, _, _, cx| {
                this.switcher_open = !this.switcher_open;
                cx.notify();
            }))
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
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if is_scratch {
                        t.ink_secondary
                    } else {
                        t.ink_bright
                    })
                    .child(ws_name),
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

        let weak_switcher = cx.entity().downgrade();
        let switcher_el = StudioPopover::render_anchored_trigger(
            "explorer-folder-switcher-root",
            "explorer-switcher-popover",
            t,
            Anchor::TopLeft,
            4.0,
            236.0,
            open,
            reduce_motion,
            switcher_trigger,
            self.switcher_trigger_bounds.clone(),
            None,
            None,
            move |_, cx| {
                let _ = weak_switcher.update(cx, |this, cx| {
                    this.switcher_open = false;
                    cx.notify();
                });
            },
        );

        let header = div()
            .id("explorer-workspace-header")
            .relative()
            .h(px(34.0))
            .px(px(SPACE_3))
            .flex_shrink_0()
            .border_b_1()
            .border_color(t.grid_minor)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_1))
            .child(div().flex_1().min_w_0().child(switcher_el))
            .child(
                StudioButton::icon_only(
                    "explorer-refresh-btn",
                    t,
                    StudioIcon::Refresh,
                    22.0,
                    t.ink_muted,
                    t.surface_hover,
                )
                .tooltip(crate::ui::studio_tooltip(t, "Refresh file tree"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.bridge.update(cx, |b, cx| b.refresh_tree(cx));
                })),
            );

        header.when(open, |header| {
            let body = div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .id("explorer-open-folder-native-btn")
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
                            this.switcher_open = false;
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
                            .id("explorer-new-worktree-btn")
                            .h(px(26.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switcher_open = false;
                                this.bridge
                                    .update(cx, |b, cx| b.new_session_in_worktree(cx));
                                cx.notify();
                            }))
                            .child(icon(StudioIcon::GitBranch, ICON_SM, t.ink_secondary))
                            .child("New Session in Worktree"),
                    )
                })
                .child(
                    div()
                        .px(px(SPACE_1))
                        .pt(px(SPACE_HALF))
                        .child(self.path_input.clone()),
                )
                .when(!recent.is_empty(), |col| {
                    col.child(
                        div()
                            .h(px(1.0))
                            .mx(px(SPACE_1))
                            .my(px(SPACE_HALF))
                            .bg(t.grid_minor),
                    )
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .child(StudioEyebrow::render(t, "Recent Projects")),
                    )
                    .children(recent.into_iter().take(6).enumerate().map(|(i, proj)| {
                        let p = proj.path.clone();
                        div()
                            .id(("explorer-recent", i))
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
                            .gap(px(SPACE_1))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    b.open_folder_at(p.clone(), cx);
                                });
                                this.switcher_open = false;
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
                            .mx(px(SPACE_1))
                            .my(px(SPACE_HALF))
                            .bg(t.grid_minor),
                    )
                    .child(
                        div()
                            .id("explorer-close-project-btn")
                            .h(px(26.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switcher_open = false;
                                this.bridge.update(cx, |b, cx| b.close_project(cx));
                                cx.notify();
                            }))
                            .child(icon(StudioIcon::Close, ICON_SM, t.ink_muted))
                            .child("Close Project"),
                    )
                })
                .into_any_element();

            let out_bounds = self.switcher_trigger_bounds.clone();
            header.child(
                div()
                    .absolute()
                    .top_full()
                    .left_0()
                    .w(px(0.0))
                    .h(px(0.0))
                    .child(StudioPopover::render(
                        "explorer-switcher-popover",
                        t,
                        Anchor::TopLeft,
                        236.0,
                        reduce_motion,
                        div()
                            .on_mouse_down_out(cx.listener(
                                move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    if out_bounds.get().is_some_and(|b| b.contains(&ev.position)) {
                                        return;
                                    }
                                    this.switcher_open = false;
                                    cx.notify();
                                },
                            ))
                            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                                if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                                    cx.stop_propagation();
                                    this.switcher_open = false;
                                    cx.notify();
                                }
                            }))
                            .child(body)
                            .into_any_element(),
                    )),
            )
        })
    }
}

impl Render for ExplorerPaneView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, has_root, rows, active_path) = self.bridge.read_with(cx, |b, _| {
            let git_letters = build_git_letter_map(&b.git_entries);
            let rows = b
                .file_tree
                .root
                .as_ref()
                .map(|r| flatten_file_tree(r, &self.expanded, &git_letters))
                .unwrap_or_default();
            let active_path = match &b.active_tab {
                Some(EditorTabKind::File(id)) => b
                    .buffer_by_id(id)
                    .map(|buf| buf.path.as_str().replace('\\', "/")),
                _ => None,
            };
            (b.theme(), b.file_tree.root.is_some(), rows, active_path)
        });

        let row_count = rows.len();
        let inline_bar = self.inline_op.as_ref().map(|op| {
            let label = match op {
                ExplorerInlineOp::NewFile { .. } => "NEW FILE",
                ExplorerInlineOp::NewFolder { .. } => "NEW FOLDER",
                ExplorerInlineOp::Rename { .. } => "RENAME",
            };
            div()
                .w_full()
                .flex_shrink_0()
                .px(px(SPACE_2))
                .py(px(SPACE_2))
                .bg(t.elevated)
                .border_b_1()
                .border_color(t.grid_minor)
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.pyrite)
                                .child(label),
                        )
                        .child(
                            StudioButton::icon_only(
                                "explorer-inline-cancel",
                                t,
                                StudioIcon::Close,
                                18.0,
                                t.ink_muted,
                                t.surface_hover,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.inline_op = None;
                                cx.notify();
                            })),
                        ),
                )
                .child(self.inline_input.clone())
        });
        let delete_bar = self.confirm_delete_rel.clone().map(|rel| {
            let rel_exec = rel.clone();
            div()
                .w_full()
                .flex_shrink_0()
                .px(px(SPACE_2))
                .py(px(SPACE_2))
                .bg(t.err_well)
                .border_b_1()
                .border_color(t.err)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                    if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                        cx.stop_propagation();
                        this.confirm_delete_rel = None;
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_bright)
                        .child(format!("Delete {rel}?")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(
                            StudioButton::new(
                                "explorer-delete-cancel",
                                "Cancel",
                                t,
                                ButtonVariant::Ghost,
                                None,
                                false,
                            )
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_BADGE))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_delete_rel = None;
                                cx.notify();
                            })),
                        )
                        .child(
                            StudioButton::new(
                                "explorer-delete-confirm",
                                "Delete",
                                t,
                                ButtonVariant::Danger,
                                None,
                                false,
                            )
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .text_size(px(TYPE_BADGE))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.execute_delete(&rel_exec, cx);
                                },
                            )),
                        ),
                )
        });
        let menu_el = self.context_menu.clone();

        div()
            .id("explorer-pane")
            .size_full()
            .bg(t.surface)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.render_workspace_header(t, cx))
            .when_some(inline_bar, |el, bar| el.child(bar))
            .when_some(delete_bar, |el, bar| el.child(bar))
            .child(if !has_root {
                div()
                    .id("explorer-empty-callout-scroll")
                    .debug_selector(|| "explorer-empty-callout-scroll".to_string())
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
                        Some(
                            "Scratch mode stays active for chat, web research, and planning."
                                .into(),
                        ),
                        Some(
                            StudioButton::new(
                                "explorer-empty-open-btn",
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
            } else if rows.is_empty() {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(StudioEmptyState::render(
                        t,
                        StudioIcon::Files,
                        "Workspace is empty",
                        "No files were found in this directory.",
                        None,
                    ))
                    .into_any_element()
            } else {
                div().flex_1().min_h_0().w_full().py(px(SPACE_1)).child(
                    uniform_list(
                        "explorer-tree-list",
                        row_count,
                        cx.processor(move |_this, range: Range<usize>, _window, _cx| {
                            range
                                .map(|idx| {
                                    let row = &rows[idx];
                                    let is_active =
                                        active_path.as_deref() == Some(row.path.as_str());
                                    let indent = 8.0 + (row.depth as f32) * 14.0;
                                    let path_for_click = row.path.clone();
                                    let row_for_menu = row.clone();
                                    let is_dir = row.is_dir;

                                    let fg = if row.is_ignored {
                                        t.ink_disabled
                                    } else if is_active {
                                        t.ink_bright
                                    } else if let Some(letter) = row.git_letter {
                                        match letter {
                                            'M' => t.warn,
                                            'A' => t.ok,
                                            'D' => t.err,
                                            _ => t.ink_primary,
                                        }
                                    } else if is_dir {
                                        t.ink_primary
                                    } else {
                                        t.ink_secondary
                                    };

                                    div()
                                        .id(("explorer-row", idx))
                                        .relative()
                                        .w_full()
                                        .h(px(24.0))
                                        .pl(px(indent))
                                        .pr(px(SPACE_2))
                                        .bg(if is_active {
                                            t.surface_active
                                        } else {
                                            t.surface
                                        })
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .on_click(_cx.listener(move |this, _, _, cx| {
                                            if is_dir {
                                                this.toggle_dir(&path_for_click, cx);
                                            } else if this.inline_preview_mode {
                                                this.bridge.update(cx, |b, cx| {
                                                    b.open_file_preview(
                                                        &path_for_click,
                                                        false,
                                                        FilePreviewMode::Preview,
                                                        cx,
                                                    );
                                                });
                                            } else {
                                                this.bridge.update(cx, |b, cx| {
                                                    b.open_file_tab(&path_for_click, cx);
                                                });
                                            }
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            _cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                this.open_row_context_menu(&row_for_menu, ev.position, window, cx);
                                            }),
                                        )
                                        .when(is_active, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .left_0()
                                                    .top_0()
                                                    .bottom_0()
                                                    .w(px(SIDEBAR_ACCENT_PX))
                                                    .bg(t.pyrite),
                                            )
                                        })
                                        .child(if is_dir {
                                            icon(
                                                if row.is_expanded {
                                                    StudioIcon::ChevronDown
                                                } else {
                                                    StudioIcon::ChevronRight
                                                },
                                                ICON_XS,
                                                t.ink_muted,
                                            )
                                        } else {
                                            icon(StudioIcon::File, ICON_SM, t.ink_muted)
                                        })
                                        .when(is_dir, |el| {
                                            el.child(icon(
                                                StudioIcon::Folder,
                                                ICON_SM,
                                                if row.is_ignored {
                                                    t.ink_disabled
                                                } else {
                                                    t.ink_secondary
                                                },
                                            ))
                                        })
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(TYPE_UI))
                                                .text_color(fg)
                                                .child(SharedString::from(row.name.clone())),
                                        )
                                        .when_some(row.git_letter, |el, letter| {
                                            el.child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .font_features(tabular_nums())
                                                    .text_size(px(TYPE_BADGE))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(git_badge_color(letter, t))
                                                    .child(letter.to_string()),
                                            )
                                        })
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .size_full(),
                )
                .into_any_element()
            })
            .when_some(menu_el, |el, menu| el.child(menu))
    }
}
