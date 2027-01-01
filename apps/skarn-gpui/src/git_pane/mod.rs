//! Studio v3 Git Status, Staging, Discard & Commit Pane.
//!
//! Backed directly by `skarn-git` (`FileStatus`, `Slot`) and `RuntimeBridge`
//! commands (`GitStage`, `GitUnstage`, `GitDiscard`, `GitCommit`).
//! Shared identically between `EditorWindow`'s Left Sidebar (`Changes` tab)
//! and `AgentsWindow`'s compact right-side Changes drawer.

mod render;
mod sections;
#[cfg(test)]
mod tests;

use gpui::{prelude::*, ClipboardItem, Context, Entity, Window};

use crate::runtime_bridge::{FilePreviewMode, RuntimeBridge};
use crate::ui::{
    ContextMenuEntry, ContextMenuItem, StudioContextMenu, StudioIcon, StudioTextInput,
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
}
