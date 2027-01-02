use std::path::{Component, Path, PathBuf};

use gpui::{prelude::*, ClipboardItem, Context, Window};
use skarn_fs::tree;

use crate::runtime_bridge::FilePreviewMode;
use crate::toasts::ToastTone;
use crate::ui::{
    context_menu::reveal_in_file_explorer, ContextMenuEntry, ContextMenuItem, StudioContextMenu,
    StudioIcon,
};

use super::{ExplorerInlineOp, ExplorerPaneView, FlatTreeRow};

/// Resolve the parent only, so a symlink leaf is operated on as a directory entry.
pub(super) fn resolve_workspace_entry(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if rel
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let name = rel.file_name()?;
    let root = root.canonicalize().ok()?;
    let parent = root.join(rel.parent()?).canonicalize().ok()?;
    parent.starts_with(&root).then(|| parent.join(name))
}

impl ExplorerPaneView {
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
        let name = name.to_owned();
        self.run_mutation(ToastTone::Ok, "Explorer action failed", cx, move |root| {
            let (parent, folder) = match op {
                ExplorerInlineOp::NewFile { parent_rel } => (parent_rel, false),
                ExplorerInlineOp::NewFolder { parent_rel } => (parent_rel, true),
                ExplorerInlineOp::Rename { target_rel } => {
                    let source = resolve_workspace_entry(root, &target_rel)
                        .ok_or("Rename path escapes workspace root.")?;
                    tree::rename(&source, &name).map_err(|err| err.to_string())?;
                    let next_rel = match target_rel.rsplit_once('/') {
                        Some((parent, _)) => format!("{parent}/{name}"),
                        None => name,
                    };
                    return Ok((format!("Renamed to {next_rel}"), None));
                }
            };
            let rel = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}/{name}")
            };
            let entry =
                resolve_workspace_entry(root, &rel).ok_or("Path escapes workspace root.")?;
            let directory = entry.parent().ok_or("Path escapes workspace root.")?;
            if folder {
                tree::create_dir(directory, &name).map_err(|err| err.to_string())?;
                Ok((
                    format!("Created folder {rel}"),
                    (!parent.is_empty()).then_some(parent),
                ))
            } else {
                tree::create_file(directory, &name).map_err(|err| err.to_string())?;
                Ok((format!("Created {rel}"), None))
            }
        });
    }

    pub(super) fn execute_delete(&mut self, rel: &str, cx: &mut Context<Self>) {
        self.confirm_delete_rel = None;
        let rel = rel.to_owned();
        self.run_mutation(ToastTone::Info, "Delete failed", cx, move |root| {
            let entry = resolve_workspace_entry(root, &rel)
                .ok_or("Cannot delete path outside workspace root.")?;
            tree::delete_path(&entry).map_err(|err| err.to_string())?;
            Ok((format!("Deleted {rel}"), None))
        });
    }

    fn run_mutation(
        &self,
        tone: ToastTone,
        failure: &'static str,
        cx: &mut Context<Self>,
        action: impl FnOnce(&Path) -> Result<(String, Option<String>), String> + Send + 'static,
    ) {
        cx.notify();
        let Some(root) = self.bridge.read(cx).workspace_root().map(PathBuf::from) else {
            self.bridge.update(cx, |b, cx| {
                b.push_toast(
                    ToastTone::Error,
                    failure,
                    Some("No workspace open.".into()),
                    None,
                    cx,
                );
            });
            return;
        };
        let workspace = root.clone();
        let task = cx.background_executor().spawn(async move { action(&root) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.bridge.read(cx).workspace_root().map(Path::new) != Some(workspace.as_path())
                {
                    return;
                }
                match result {
                    Ok((message, expand)) => {
                        if let Some(parent) = expand {
                            view.expanded.insert(parent);
                        }
                        view.bridge.update(cx, |b, cx| {
                            b.refresh_tree(cx);
                            b.push_toast(tone, message, None, None, cx);
                        });
                    }
                    Err(err) => {
                        view.bridge.update(cx, |b, cx| {
                            b.push_toast(ToastTone::Error, failure, Some(err), None, cx);
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
