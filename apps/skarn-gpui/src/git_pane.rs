//! Studio v3 Git Status, Staging, Discard & Commit Pane.
//!
//! Backed directly by `skarn-git` (`FileStatus`, `Slot`) and `RuntimeBridge`
//! commands (`GitStage`, `GitUnstage`, `GitDiscard`, `GitCommit`).
//! Shared identically between `EditorWindow`'s Left Sidebar (`Changes` tab)
//! and `AgentsWindow`'s compact right-side Changes drawer.

use gpui::{
    div, prelude::*, px, AnyElement, ClipboardItem, Context, Entity, FontWeight, MouseButton,
    Render, SharedString, Window,
};

use crate::runtime_bridge::{FilePreviewMode, RuntimeBridge};
use crate::theme::{
    tabular_nums, StudioTheme, DRAWER_HEADER_H, FONT_MONO, RADIUS_1, RADIUS_2, RADIUS_SM, SPACE_1,
    SPACE_2, SPACE_3, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{
    icon, ButtonVariant, CalloutTone, ContextMenuEntry, ContextMenuItem, StudioButton,
    StudioCallout, StudioContextMenu, StudioEmptyState, StudioIcon, StudioTextInput, ICON_SM,
    ICON_XS,
};

/// Grouped git rows matching Studio v3 sections.
#[derive(Clone, Debug, Default)]
pub struct GroupedGitEntries {
    pub staged: Vec<(String, char)>,
    pub worktree: Vec<(String, char)>,
    pub untracked: Vec<(String, char)>,
}

pub fn group_git_entries(entries: &[skarn_git::FileStatus]) -> GroupedGitEntries {
    let mut out = GroupedGitEntries::default();
    for entry in entries {
        let rel = entry.path.to_string_lossy().replace('\\', "/");
        if entry.is_staged() {
            out.staged.push((rel.clone(), entry.staged.letter()));
        }
        if entry.is_untracked() {
            out.untracked.push((rel, 'U'));
        } else if entry.worktree != skarn_git::Slot::Unmodified {
            out.worktree.push((rel, entry.worktree.letter()));
        }
    }
    out
}

fn status_color(letter: char, t: StudioTheme) -> gpui::Rgba {
    match letter {
        'M' => t.warn,
        'A' => t.ok,
        'D' => t.err,
        'U' | '?' => t.info,
        'R' => t.pyrite,
        _ => t.ink_muted,
    }
}

struct GitPaneTooltip {
    text: &'static str,
    t: StudioTheme,
}

impl Render for GitPaneTooltip {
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

/// Interactive Git Changes pane reusable across `EditorWindow` and `AgentsWindow`.
pub struct GitPaneView {
    bridge: Entity<RuntimeBridge>,
    commit_input: Entity<StudioTextInput>,
    commit_msg: String,
    commit_bar_expanded: bool,
    confirm_discard_path: Option<String>,
    open_in_agents_drawer: bool,
    context_menu: Option<Entity<StudioContextMenu>>,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl GitPaneView {
    pub fn new(
        bridge: Entity<RuntimeBridge>,
        open_in_agents_drawer: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = bridge.read(cx).theme();
        let this_weak = cx.entity().downgrade();
        let placeholder = if open_in_agents_drawer {
            "Commit message…"
        } else {
            "Commit message..."
        };
        let commit_input = cx.new(|cx| {
            StudioTextInput::new("git-commit-input", placeholder, t, cx)
                .with_compact(true)
                .on_change({
                    let weak = this_weak.clone();
                    move |val, _, cx| {
                        let _ = weak.update(cx, |v, cx| {
                            v.commit_msg = val.to_string();
                            cx.notify();
                        });
                    }
                })
                .on_submit({
                    let weak = this_weak.clone();
                    move |_, _, cx| {
                        let _ = weak.update(cx, |v, cx| {
                            v.try_commit(cx);
                        });
                    }
                })
        });

        let (initial_key, initial_theme_variant) =
            bridge.read_with(cx, |b, _| (b.git_pane_observer_key(), b.theme_variant));
        cx.observe(&bridge, |this, b, cx| {
            let (key, t) = b.read_with(cx, |br, _| (br.git_pane_observer_key(), br.theme()));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.commit_input.update(cx, |inp, cx| inp.set_theme(t, cx));
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            commit_input,
            commit_msg: String::new(),
            commit_bar_expanded: true,
            confirm_discard_path: None,
            open_in_agents_drawer,
            context_menu: None,
            last_observer_key: initial_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    fn open_row_context_menu(
        &mut self,
        rel: String,
        staged_flag: bool,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_drawer = self.open_in_agents_drawer;
        let this = cx.entity().clone();
        let this_dismiss = this.clone();
        let bridge_prev = self.bridge.clone();
        let bridge_diff = self.bridge.clone();
        let bridge_stage = self.bridge.clone();
        let rel_prev = rel.clone();
        let rel_diff = rel.clone();
        let rel_stage = rel.clone();
        let rel_copy = rel.clone();
        let rel_discard = rel.clone();

        let mut entries = vec![
            ContextMenuEntry::Action(
                ContextMenuItem::new("git-open-preview", "Open Readable Preview", move |_, cx| {
                    bridge_prev.update(cx, |b, cx| {
                        b.open_file_preview(&rel_prev, staged_flag, FilePreviewMode::Preview, cx);
                    });
                })
                .with_icon(StudioIcon::File),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("git-open-diff", "Open Diff", move |_, cx| {
                    bridge_diff.update(cx, |b, cx| {
                        if in_drawer {
                            b.open_file_preview(&rel_diff, staged_flag, FilePreviewMode::Diff, cx);
                        } else {
                            b.open_git_diff_tab(&rel_diff, staged_flag, cx);
                        }
                    });
                })
                .with_icon(StudioIcon::Diff),
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Action(
                ContextMenuItem::new(
                    "git-stage-toggle",
                    if staged_flag { "Unstage" } else { "Stage" },
                    move |_, cx| {
                        bridge_stage.update(cx, |b, cx| {
                            if staged_flag {
                                b.git_unstage(&rel_stage, cx);
                            } else {
                                b.git_stage(&rel_stage, cx);
                            }
                        });
                    },
                )
                .with_icon(if staged_flag {
                    StudioIcon::Minus
                } else {
                    StudioIcon::Plus
                }),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("git-copy-path", "Copy Path", move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(rel_copy.clone()));
                })
                .with_icon(StudioIcon::Copy),
            ),
        ];

        if !staged_flag {
            entries.push(ContextMenuEntry::Separator);
            entries.push(ContextMenuEntry::Action(
                ContextMenuItem::new("git-discard", "Discard Changes", move |_, cx| {
                    this.update(cx, |v, cx| {
                        v.confirm_discard_path = Some(rel_discard.clone());
                        cx.notify();
                    });
                })
                .with_icon(StudioIcon::Undo)
                .danger(true),
            ));
        }

        let theme = self.bridge.read(cx).theme();
        let menu = cx.new(|cx| {
            StudioContextMenu::open(
                theme,
                position,
                entries,
                None,
                move |_, cx| {
                    this_dismiss.update(cx, |v, cx| {
                        v.context_menu = None;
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

    fn try_commit(&mut self, cx: &mut Context<Self>) {
        if self.commit_msg.trim().is_empty() {
            return;
        }
        let in_flight = self.bridge.read(cx).git_op_in_flight;
        if in_flight {
            return;
        }
        let msg = self.commit_msg.clone();
        let ok = if self.open_in_agents_drawer {
            self.bridge
                .update(cx, |b, cx| b.commit_workspace_changes(&msg, cx))
        } else {
            let has_staged = self
                .bridge
                .read(cx)
                .git_entries
                .iter()
                .any(|e| e.is_staged());
            if !has_staged {
                return;
            }
            self.bridge.update(cx, |b, cx| b.git_commit(&msg, cx))
        };
        if ok {
            self.commit_msg.clear();
            self.commit_input
                .update(cx, |inp, cx| inp.set_value("", cx));
            cx.notify();
        }
    }

    fn render_section(
        &mut self,
        title: &'static str,
        rows: Vec<(String, char)>,
        kind: GitSectionKind,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if rows.is_empty() {
            return None;
        }
        let count = rows.len();
        let in_drawer = self.open_in_agents_drawer;
        let confirm_path = self.confirm_discard_path.clone();

        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_HALF))
                .child(
                    div()
                        .px(px(SPACE_3))
                        .pt(px(SPACE_2))
                        .pb(px(SPACE_1))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.ink_muted)
                                .child(title),
                        )
                        .child(
                            div()
                                .px(px(SPACE_1))
                                .rounded(px(RADIUS_1))
                                .bg(t.elevated)
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_secondary)
                                .child(count.to_string()),
                        ),
                )
                .children(rows.into_iter().enumerate().map(|(idx, (rel, letter))| {
                    let file_name = rel
                        .rsplit_once('/')
                        .map(|(_, f)| f.to_string())
                        .unwrap_or_else(|| rel.clone());
                    let staged_flag = kind == GitSectionKind::Staged;
                    let is_confirming = confirm_path.as_deref() == Some(rel.as_str());
                    let rel_open = rel.clone();
                    let rel_editor = rel.clone();
                    let rel_editor_dbg = rel.clone();
                    let rel_menu = rel.clone();
                    let rel_act = rel.clone();
                    let rel_discard = rel.clone();
                    let rel_confirm = rel.clone();
                    let show_open_in_editor = in_drawer && letter != 'D';

                    let row_el = div()
                        .id(SharedString::from(format!("git-row-{title}-{idx}")))
                        .group("git-row")
                        .w_full()
                        .h(px(26.0))
                        .px(px(SPACE_3))
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if in_drawer {
                                this.bridge.update(cx, |b, cx| {
                                    b.select_agents_diff(&rel_open, staged_flag, cx);
                                });
                            } else {
                                this.bridge.update(cx, |b, cx| {
                                    b.open_git_diff_tab(&rel_open, staged_flag, cx);
                                });
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_row_context_menu(
                                    rel_menu.clone(),
                                    staged_flag,
                                    ev.position,
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(icon(StudioIcon::File, ICON_SM, t.ink_muted))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(TYPE_UI))
                                .text_color(t.ink_primary)
                                .child(file_name),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_HALF))
                                .when(show_open_in_editor, |acts| {
                                    acts.child(
                                        StudioButton::icon_only(
                                            SharedString::from(format!(
                                                "git-open-editor-{title}-{idx}"
                                            )),
                                            t,
                                            StudioIcon::PopOut,
                                            20.0,
                                            t.ink_muted,
                                            t.surface_active,
                                        )
                                        .debug_selector(move || {
                                            format!("inspector-change-open-editor-{rel_editor_dbg}")
                                        })
                                        .tooltip(move |_, cx| {
                                            cx.new(|_| GitPaneTooltip {
                                                text: "Open in Editor",
                                                t,
                                            })
                                            .into()
                                        })
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                let bridge = this.bridge.clone();
                                                let path = rel_editor.clone();
                                                bridge.update(cx, |b, cx| {
                                                    b.record_editor_handoff(&path, cx);
                                                });
                                                crate::open_or_focus_editor_window(bridge, cx);
                                            }),
                                        ),
                                    )
                                })
                                .when(!staged_flag, |acts| {
                                    acts.child(
                                        StudioButton::icon_only(
                                            SharedString::from(format!(
                                                "git-discard-{title}-{idx}"
                                            )),
                                            t,
                                            StudioIcon::Undo,
                                            20.0,
                                            t.ink_muted,
                                            t.surface_active,
                                        )
                                        .tooltip(crate::ui::studio_tooltip(t, "Discard changes"))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.confirm_discard_path =
                                                    Some(rel_discard.clone());
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    StudioButton::icon_only(
                                        SharedString::from(format!(
                                            "git-stage-toggle-{title}-{idx}"
                                        )),
                                        t,
                                        if staged_flag {
                                            StudioIcon::Minus
                                        } else {
                                            StudioIcon::Plus
                                        },
                                        20.0,
                                        if staged_flag { t.ink_secondary } else { t.ok },
                                        t.surface_active,
                                    )
                                    .tooltip(crate::ui::studio_tooltip(
                                        t,
                                        if staged_flag {
                                            "Unstage file"
                                        } else {
                                            "Stage file"
                                        },
                                    ))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.bridge.update(cx, |b, cx| {
                                                if staged_flag {
                                                    b.git_unstage(&rel_act, cx);
                                                } else {
                                                    b.git_stage(&rel_act, cx);
                                                }
                                            });
                                        },
                                    )),
                                ),
                        )
                        .child(
                            div()
                                .w(px(14.0))
                                .text_right()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(status_color(letter, t))
                                .child(letter.to_string()),
                        );

                    if is_confirming {
                        div()
                            .flex()
                            .flex_col()
                            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                                if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                                    cx.stop_propagation();
                                    this.confirm_discard_path = None;
                                    cx.notify();
                                }
                            }))
                            .child(row_el)
                            .child(
                                div()
                                    .mx(px(SPACE_2))
                                    .mb(px(SPACE_1))
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.err_well)
                                    .border_1()
                                    .border_color(t.err)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .text_size(px(TYPE_META))
                                            .text_color(t.ink_bright)
                                            .child("Discard changes?"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "git-discard-cancel-{title}-{idx}"
                                                    )),
                                                    "No",
                                                    t,
                                                    ButtonVariant::Ghost,
                                                    None,
                                                    false,
                                                )
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.confirm_discard_path = None;
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "git-discard-ok-{title}-{idx}"
                                                    )),
                                                    "Discard",
                                                    t,
                                                    ButtonVariant::Danger,
                                                    None,
                                                    false,
                                                )
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.confirm_discard_path = None;
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.git_discard(&rel_confirm, cx);
                                                    });
                                                })),
                                            ),
                                    ),
                            )
                            .into_any_element()
                    } else {
                        row_el.into_any_element()
                    }
                }))
                .into_any_element(),
        )
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum GitSectionKind {
    Staged,
    Worktree,
    Untracked,
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn group_git_entries_splits_staged_worktree_and_untracked() {
        let entries = vec![
            skarn_git::FileStatus {
                path: PathBuf::from("src/a.rs"),
                abs_path: PathBuf::from("/repo/src/a.rs"),
                staged: skarn_git::Slot::Modified,
                worktree: skarn_git::Slot::Unmodified,
            },
            skarn_git::FileStatus {
                path: PathBuf::from("src/b.rs"),
                abs_path: PathBuf::from("/repo/src/b.rs"),
                staged: skarn_git::Slot::Modified,
                worktree: skarn_git::Slot::Modified,
            },
            skarn_git::FileStatus {
                path: PathBuf::from("src/new.rs"),
                abs_path: PathBuf::from("/repo/src/new.rs"),
                staged: skarn_git::Slot::Unmodified,
                worktree: skarn_git::Slot::New,
            },
        ];

        let grouped = group_git_entries(&entries);
        assert_eq!(grouped.staged.len(), 2);
        assert_eq!(grouped.worktree.len(), 1);
        assert_eq!(grouped.untracked.len(), 1);
        assert_eq!(grouped.untracked[0].1, 'U');
    }
}
