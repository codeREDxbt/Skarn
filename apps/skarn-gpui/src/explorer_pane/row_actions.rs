use std::path::PathBuf;

use gpui::{prelude::*, ClipboardItem, Context, Window};

use crate::runtime_bridge::FilePreviewMode;
use crate::toasts::ToastTone;
use crate::ui::{
    context_menu::reveal_in_file_explorer, ContextMenuEntry, ContextMenuItem, StudioContextMenu,
    StudioIcon,
};

use super::{ExplorerInlineOp, ExplorerPaneView, FlatTreeRow};

impl ExplorerPaneView {
    pub(super) fn safe_resolve_in_workspace(
        &self,
        rel: &str,
        cx: &gpui::App,
    ) -> Option<(PathBuf, PathBuf)> {
        let root_str = self.bridge.read(cx).workspace_root()?.to_string();
        let root_canon = std::fs::canonicalize(root_str).ok()?;
        let candidate = if rel.is_empty() {
            root_canon.clone()
        } else {
            root_canon.join(rel)
        };
        if let Ok(canon) = std::fs::canonicalize(&candidate) {
            if canon.starts_with(&root_canon) {
                return Some((root_canon, canon));
            }
            return None;
        }
        // For new paths that don't exist yet, verify parent stays inside workspace root.
        let parent = candidate.parent()?;
        let parent_canon = std::fs::canonicalize(parent).ok()?;
        if !parent_canon.starts_with(&root_canon) {
            return None;
        }
        let name = candidate.file_name()?;
        Some((root_canon, parent_canon.join(name)))
    }

    pub(super) fn begin_inline_op(
        &mut self,
        op: ExplorerInlineOp,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inline_op = Some(op);
        self.confirm_delete_rel = None;
        let val = initial.to_string();
        self.inline_input.update(cx, |inp, cx| {
            inp.set_value(val, cx);
            inp.select_all_and_focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn commit_inline_op(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(op) = self.inline_op.take() else {
            return;
        };
        if name.is_empty() || name.contains("..") {
            cx.notify();
            return;
        }
        let res: Result<String, String> = match op {
            ExplorerInlineOp::NewFile { parent_rel } => {
                let rel = if parent_rel.is_empty() {
                    name.to_string()
                } else {
                    format!("{parent_rel}/{name}")
                };
                match self.safe_resolve_in_workspace(&rel, cx) {
                    Some((_, abs)) => {
                        if let Some(parent) = abs.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if abs.exists() {
                            Err(format!("{rel} already exists"))
                        } else {
                            std::fs::write(&abs, "")
                                .map(|_| format!("Created {rel}"))
                                .map_err(|e| e.to_string())
                        }
                    }
                    None => Err("Path escapes workspace root.".into()),
                }
            }
            ExplorerInlineOp::NewFolder { parent_rel } => {
                let rel = if parent_rel.is_empty() {
                    name.to_string()
                } else {
                    format!("{parent_rel}/{name}")
                };
                match self.safe_resolve_in_workspace(&rel, cx) {
                    Some((_, abs)) => std::fs::create_dir_all(&abs)
                        .map(|_| {
                            if !parent_rel.is_empty() {
                                self.expanded.insert(parent_rel);
                            }
                            format!("Created folder {rel}")
                        })
                        .map_err(|e| e.to_string()),
                    None => Err("Path escapes workspace root.".into()),
                }
            }
            ExplorerInlineOp::Rename { target_rel } => {
                let parent = target_rel
                    .rsplit_once('/')
                    .map(|(p, _)| p.to_string())
                    .unwrap_or_default();
                let next_rel = if parent.is_empty() {
                    name.to_string()
                } else {
                    format!("{parent}/{name}")
                };
                match (
                    self.safe_resolve_in_workspace(&target_rel, cx),
                    self.safe_resolve_in_workspace(&next_rel, cx),
                ) {
                    (Some((_, old_abs)), Some((_, new_abs))) => std::fs::rename(&old_abs, &new_abs)
                        .map(|_| format!("Renamed to {next_rel}"))
                        .map_err(|e| e.to_string()),
                    _ => Err("Rename path escapes workspace root.".into()),
                }
            }
        };
        match res {
            Ok(msg) => {
                self.bridge.update(cx, |b, cx| {
                    b.refresh_tree(cx);
                    b.push_toast(ToastTone::Ok, msg, None, None, cx);
                });
            }
            Err(err) => {
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Error,
                        "Explorer action failed",
                        Some(err),
                        None,
                        cx,
                    );
                });
            }
        }
        cx.notify();
    }

    pub(super) fn execute_delete(&mut self, rel: &str, cx: &mut Context<Self>) {
        self.confirm_delete_rel = None;
        let res = match self.safe_resolve_in_workspace(rel, cx) {
            Some((root, abs)) if abs != root => if abs.is_dir() {
                std::fs::remove_dir_all(&abs)
            } else {
                std::fs::remove_file(&abs)
            }
            .map_err(|e| e.to_string()),
            _ => Err("Cannot delete path outside workspace root.".into()),
        };
        match res {
            Ok(()) => {
                self.bridge.update(cx, |b, cx| {
                    b.refresh_tree(cx);
                    b.push_toast(ToastTone::Info, format!("Deleted {rel}"), None, None, cx);
                });
            }
            Err(err) => {
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(ToastTone::Error, "Delete failed", Some(err), None, cx);
                });
            }
        }
        cx.notify();
    }

    pub(super) fn open_row_context_menu(
        &mut self,
        row: &FlatTreeRow,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rel = row.path.clone();
        let is_dir = row.is_dir;
        let leaf = row.name.clone();
        let parent_dir = if is_dir {
            rel.clone()
        } else {
            rel.rsplit_once('/')
                .map(|(p, _)| p.to_string())
                .unwrap_or_default()
        };
        let abs_opt = self
            .bridge
            .read(cx)
            .workspace_root()
            .map(|r| PathBuf::from(r).join(&rel));
        let full_path_str = abs_opt
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| rel.clone());

        let this = cx.entity().clone();
        let this_new_file = this.clone();
        let this_new_dir = this.clone();
        let this_rename = this.clone();
        let this_del = this.clone();
        let this_dismiss = this.clone();
        let bridge_open = self.bridge.clone();
        let bridge_prev = self.bridge.clone();
        let bridge_chat = self.bridge.clone();

        let rel_open = rel.clone();
        let rel_prev = rel.clone();
        let rel_chat = rel.clone();
        let rel_copy = rel.clone();
        let rel_rename = rel.clone();
        let rel_del = rel.clone();
        let pf_new_file = parent_dir.clone();
        let pf_new_dir = parent_dir.clone();

        let mut entries = Vec::new();
        if !is_dir {
            entries.push(ContextMenuEntry::Action(
                ContextMenuItem::new("exp-open-file", "Open File", move |_, cx| {
                    bridge_open.update(cx, |b, cx| b.open_file_tab(&rel_open, cx));
                })
                .with_icon(StudioIcon::File),
            ));
            entries.push(ContextMenuEntry::Action(
                ContextMenuItem::new("exp-open-preview", "Open in Preview", move |_, cx| {
                    bridge_prev.update(cx, |b, cx| {
                        b.open_file_preview(&rel_prev, false, FilePreviewMode::Preview, cx);
                    });
                })
                .with_icon(StudioIcon::Code),
            ));
        } else {
            let rel_toggle = rel.clone();
            let this_toggle = this.clone();
            let label = if row.is_expanded {
                "Collapse Folder"
            } else {
                "Expand Folder"
            };
            entries.push(ContextMenuEntry::Action(
                ContextMenuItem::new("exp-toggle-dir", label, move |_, cx| {
                    this_toggle.update(cx, |v, cx| v.toggle_dir(&rel_toggle, cx));
                })
                .with_icon(StudioIcon::Folder),
            ));
        }
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("exp-add-chat", "Add to Chat (@file)", move |_, cx| {
                bridge_chat.update(cx, |b, cx| {
                    b.queue_composer_mention(
                        format!("@{rel_chat}"),
                        "Added @file to chat composer",
                        cx,
                    );
                });
            })
            .with_icon(StudioIcon::Spark),
        ));
        entries.push(ContextMenuEntry::Separator);
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("exp-copy-rel", "Copy Relative Path", move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(rel_copy.clone()));
            })
            .with_icon(StudioIcon::Copy),
        ));
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("exp-copy-full", "Copy Full Path", move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(full_path_str.clone()));
            })
            .with_icon(StudioIcon::Copy),
        ));
        entries.push(ContextMenuEntry::Separator);
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("exp-new-file", "New File", move |w, cx| {
                this_new_file.update(cx, |v, cx| {
                    v.begin_inline_op(
                        ExplorerInlineOp::NewFile {
                            parent_rel: pf_new_file.clone(),
                        },
                        "",
                        w,
                        cx,
                    );
                });
            })
            .with_icon(StudioIcon::Plus),
        ));
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("exp-new-folder", "New Folder", move |w, cx| {
                this_new_dir.update(cx, |v, cx| {
                    v.begin_inline_op(
                        ExplorerInlineOp::NewFolder {
                            parent_rel: pf_new_dir.clone(),
                        },
                        "",
                        w,
                        cx,
                    );
                });
            })
            .with_icon(StudioIcon::Folder),
        ));
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("exp-rename", "Rename", move |w, cx| {
                this_rename.update(cx, |v, cx| {
                    v.begin_inline_op(
                        ExplorerInlineOp::Rename {
                            target_rel: rel_rename.clone(),
                        },
                        &leaf,
                        w,
                        cx,
                    );
                });
            })
            .with_icon(StudioIcon::Edit),
        ));
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("exp-delete", "Delete", move |_, cx| {
                this_del.update(cx, |v, cx| {
                    v.confirm_delete_rel = Some(rel_del.clone());
                    v.inline_op = None;
                    cx.notify();
                });
            })
            .with_icon(StudioIcon::Trash)
            .danger(true),
        ));
        entries.push(ContextMenuEntry::Separator);
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("exp-reveal", "Reveal in Windows Explorer", move |_, _| {
                if let Some(ref abs) = abs_opt {
                    reveal_in_file_explorer(abs);
                }
            })
            .with_icon(StudioIcon::PopOut)
            .disabled(self.bridge.read(cx).workspace_root().is_none()),
        ));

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
}
