//! Studio v3 Virtualized File Tree Explorer & `Ctrl+P` Quick Open Modal.
//!
//! Backed directly by `SkarnRuntime`'s `FileTreeDto`, `skarn_git::FileStatus`
//! indicators (`M`, `A`, `U`, `D`, `R`), and `skarn_fs::fuzzy::fuzzy_find`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    actions, div, prelude::*, px, uniform_list, Anchor, App, Bounds, ClipboardItem, Context,
    Entity, FocusHandle, Focusable, FontWeight, KeyBinding, MouseButton, Pixels, Render,
    ScrollStrategy, SharedString, UniformListScrollHandle, Window,
};
use skarn_protocol::{FileTreeNodeDto, FileTreeNodeKind};

use crate::runtime_bridge::{EditorTabKind, FilePreviewMode, RuntimeBridge};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_SM, SIDEBAR_ACCENT_PX, SPACE_1, SPACE_2,
    SPACE_3, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::toasts::ToastTone;
use crate::ui::{
    context_menu::reveal_in_file_explorer, icon, ButtonVariant, CalloutTone, ContextMenuEntry,
    ContextMenuItem, StudioButton, StudioCallout, StudioContextMenu, StudioEmptyState,
    StudioEyebrow, StudioIcon, StudioKeycap, StudioModal, StudioPopover, StudioTextInput, ICON_MD,
    ICON_SM, ICON_XS,
};

actions!(
    quick_open,
    [QuickOpenUp, QuickOpenDown, QuickOpenAccept, QuickOpenCancel]
);

pub fn register_quick_open_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", QuickOpenUp, Some("QuickOpenModal")),
        KeyBinding::new("down", QuickOpenDown, Some("QuickOpenModal")),
        KeyBinding::new("enter", QuickOpenAccept, Some("QuickOpenModal")),
        KeyBinding::new("escape", QuickOpenCancel, Some("QuickOpenModal")),
    ]);
}

/// Flattened visible row in the virtualized explorer tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlatTreeRow {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub is_expanded: bool,
    pub is_ignored: bool,
    pub git_letter: Option<char>,
}

/// Flatten `FileTreeNodeDto` into ordered visible rows respecting `expanded`.
pub fn flatten_file_tree(
    root: &FileTreeNodeDto,
    expanded: &HashSet<String>,
    git_letters: &HashMap<String, char>,
) -> Vec<FlatTreeRow> {
    let mut out = Vec::new();
    for child in &root.children {
        push_node(child, 0, expanded, git_letters, &mut out);
    }
    out
}

fn push_node(
    node: &FileTreeNodeDto,
    depth: usize,
    expanded: &HashSet<String>,
    git_letters: &HashMap<String, char>,
    out: &mut Vec<FlatTreeRow>,
) {
    let rel = node.path.as_str().replace('\\', "/");
    let is_dir = node.kind == FileTreeNodeKind::Directory;
    let is_expanded = is_dir && expanded.contains(&rel);
    let is_ignored = is_likely_ignored_name(&node.name);
    let git_letter = if is_dir {
        None
    } else {
        git_letters.get(&rel).copied()
    };
    out.push(FlatTreeRow {
        path: rel.clone(),
        name: node.name.clone(),
        depth,
        is_dir,
        is_expanded,
        is_ignored,
        git_letter,
    });
    if is_expanded {
        for child in &node.children {
            push_node(child, depth + 1, expanded, git_letters, out);
        }
    }
}

/// Return `true` when `path` has a known binary/asset extension that should be
/// deprioritized below source, config, and Markdown files in Quick Open.
pub fn is_binary_asset_path(path: &str) -> bool {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "otf"
            | "ttf"
            | "woff"
            | "woff2"
            | "eot"
            | "ico"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "pdf"
            | "zip"
            | "tar"
            | "gz"
            | "7z"
            | "exe"
            | "dll"
            | "so"
            | "dylib"
            | "pdb"
            | "lib"
            | "a"
            | "bin"
            | "wasm"
            | "mp3"
            | "mp4"
            | "wav"
            | "ogg"
            | "flac"
            | "avi"
            | "mov"
            | "webm"
    )
}

/// Ranking tier for Quick Open (`0` = source/config/docs, `1` = other text, `2` = binary assets).
pub fn quick_open_file_priority(path: &str) -> u8 {
    if is_binary_asset_path(path) {
        return 2;
    }
    let lower = path.to_ascii_lowercase();
    let leaf = lower
        .rsplit_once(['/', '\\'])
        .map(|(_, f)| f)
        .unwrap_or(lower.as_str());
    let ext = std::path::Path::new(leaf)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if matches!(
        ext,
        "rs" | "ts"
            | "tsx"
            | "mts"
            | "cts"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "py"
            | "go"
            | "java"
            | "kt"
            | "c"
            | "cpp"
            | "h"
            | "hpp"
            | "cs"
            | "rb"
            | "php"
            | "swift"
            | "zig"
            | "toml"
            | "json"
            | "jsonc"
            | "yaml"
            | "yml"
            | "md"
            | "mdx"
            | "markdown"
            | "txt"
            | "css"
            | "scss"
            | "html"
            | "htm"
            | "xml"
            | "sql"
            | "sh"
            | "bash"
            | "zsh"
            | "ps1"
            | "psm1"
            | "iss"
    ) || matches!(leaf, "cargo.lock" | "makefile" | "dockerfile" | "license")
    {
        0
    } else {
        1
    }
}

/// Rank workspace files for Quick Open (`Ctrl+P`), ensuring source/config/markdown
/// files always outrank binary assets (`.otf`, `.ttf`, `.woff2`, `.ico`, `.png`, `.exe`, `.dll`).
pub fn rank_quick_open_files(files: &[(PathBuf, String)], query: &str) -> Vec<(String, String)> {
    let q = query.trim();
    if q.is_empty() {
        let mut ordered: Vec<(u8, String, String)> = files
            .iter()
            .map(|(p, tag)| {
                let disp = skarn_fs::fuzzy::display_path(p);
                let prio = quick_open_file_priority(&disp);
                (prio, disp, tag.clone())
            })
            .collect();
        ordered.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
        });
        return ordered
            .into_iter()
            .take(40)
            .map(|(_, path, tag)| (path, tag))
            .collect();
    }
    let mut scored: Vec<(bool, std::cmp::Reverse<u16>, String, String)> =
        skarn_fs::fuzzy::fuzzy_find(q, files)
            .into_iter()
            .map(|m| {
                let disp = skarn_fs::fuzzy::display_path(&m.path);
                let is_bin = is_binary_asset_path(&disp);
                (is_bin, std::cmp::Reverse(m.score), disp, m.tag)
            })
            .collect();
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    scored
        .into_iter()
        .map(|(_, _, path, tag)| (path, tag))
        .collect()
}

/// Collect every workspace file `(PathBuf, parent_tag)` for Quick Open fuzzy search.
pub fn collect_workspace_files(root: &FileTreeNodeDto) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    collect_files_rec(root, &mut out);
    out
}

fn collect_files_rec(node: &FileTreeNodeDto, out: &mut Vec<(PathBuf, String)>) {
    if node.kind == FileTreeNodeKind::File {
        let rel = node.path.as_str().replace('\\', "/");
        let tag = rel
            .rsplit_once('/')
            .map(|(dir, _)| dir.to_string())
            .unwrap_or_default();
        out.push((PathBuf::from(rel), tag));
    } else {
        for child in &node.children {
            collect_files_rec(child, out);
        }
    }
}

fn is_likely_ignored_name(name: &str) -> bool {
    matches!(
        name,
        "target" | "node_modules" | "dist" | "build" | ".next" | "__pycache__" | ".venv"
    )
}

/// Map `skarn_git::FileStatus` entries to compact Explorer badges (`M`, `A`, `U`, `D`, `R`).
pub fn build_git_letter_map(entries: &[skarn_git::FileStatus]) -> HashMap<String, char> {
    let mut map = HashMap::with_capacity(entries.len());
    for entry in entries {
        let rel = entry.path.to_string_lossy().replace('\\', "/");
        let ch = if entry.is_untracked() {
            'U'
        } else {
            entry.letter()
        };
        if ch != ' ' {
            map.insert(rel, ch);
        }
    }
    map
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
enum ExplorerInlineOp {
    NewFile { parent_rel: String },
    NewFolder { parent_rel: String },
    Rename { target_rel: String },
}

/// Virtualized Explorer panel shown inside the Editor window's left sidebar or
/// `Skarn — Agents`'s Right Inspector (`Files` tab).
pub struct ExplorerPaneView {
    bridge: Entity<RuntimeBridge>,
    inline_preview_mode: bool,
    expanded: HashSet<String>,
    switcher_open: bool,
    switcher_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    path_input: Entity<StudioTextInput>,
    inline_op: Option<ExplorerInlineOp>,
    inline_input: Entity<StudioTextInput>,
    confirm_delete_rel: Option<String>,
    context_menu: Option<Entity<StudioContextMenu>>,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl ExplorerPaneView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_inner(bridge, false, cx)
    }

    pub fn new_inline_preview(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_inner(bridge, true, cx)
    }

    #[cfg(test)]
    pub fn is_inline_preview_mode(&self) -> bool {
        self.inline_preview_mode
    }

    fn new_inner(
        bridge: Entity<RuntimeBridge>,
        inline_preview_mode: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = bridge.read(cx).theme();
        let bridge_for_submit = bridge.clone();
        let path_input = cx.new(|cx| {
            StudioTextInput::new(
                "explorer-folder-path-input",
                "Open folder path (e.g. E:\\Projects\\App)...",
                t,
                cx,
            )
            .with_monospace(true)
            .with_compact(true)
            .on_submit(move |val, _, cx| {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    bridge_for_submit.update(cx, |b, cx| {
                        b.open_folder_at(trimmed.to_string(), cx);
                    });
                }
            })
        });

        let weak_self = cx.entity().downgrade();
        let weak_cancel = weak_self.clone();
        let inline_input = cx.new(|cx| {
            StudioTextInput::new("explorer-inline-op-input", "Enter name...", t, cx)
                .with_monospace(true)
                .with_compact(true)
                .on_submit(move |val, _, cx| {
                    let trimmed = val.trim().to_string();
                    let _ = weak_self.update(cx, |this, cx| {
                        this.commit_inline_op(&trimmed, cx);
                    });
                })
                .on_cancel(move |_, cx| {
                    let _ = weak_cancel.update(cx, |this, cx| {
                        this.inline_op = None;
                        cx.notify();
                    });
                })
        });

        let mut expanded = HashSet::new();
        if let Some(root) = &bridge.read(cx).file_tree.root {
            for child in &root.children {
                if child.kind == FileTreeNodeKind::Directory && matches!(child.name.as_str(), "src")
                {
                    expanded.insert(child.path.as_str().replace('\\', "/"));
                }
            }
        }

        let (initial_key, initial_theme_variant) =
            bridge.read_with(cx, |b, _| (b.explorer_observer_key(), b.theme_variant));
        cx.observe(&bridge, |this, b, cx| {
            let (key, t) = b.read_with(cx, |br, _| (br.explorer_observer_key(), br.theme()));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.path_input.update(cx, |inp, cx| inp.set_theme(t, cx));
                this.inline_input.update(cx, |inp, cx| inp.set_theme(t, cx));
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            inline_preview_mode,
            expanded,
            switcher_open: false,
            path_input,
            inline_op: None,
            inline_input,
            confirm_delete_rel: None,
            context_menu: None,
            switcher_trigger_bounds: Rc::new(Cell::new(None)),
            last_observer_key: initial_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    fn safe_resolve_in_workspace(&self, rel: &str, cx: &gpui::App) -> Option<(PathBuf, PathBuf)> {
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

    fn begin_inline_op(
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

    fn commit_inline_op(&mut self, name: &str, cx: &mut Context<Self>) {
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

    fn execute_delete(&mut self, rel: &str, cx: &mut Context<Self>) {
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

    fn open_row_context_menu(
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

    fn toggle_dir(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_string());
        }
        cx.notify();
    }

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

/// Fuzzy Quick Open (`Ctrl+P`) modal powered by `skarn_fs::fuzzy::fuzzy_find`.
pub struct QuickOpenModal {
    bridge: Entity<RuntimeBridge>,
    inline_preview_mode: bool,
    input: Entity<StudioTextInput>,
    query: String,
    selected_idx: usize,
    scroll_handle: UniformListScrollHandle,
    cached_tree_rev: Cell<Option<u64>>,
    cached_all_files: RefCell<Vec<(PathBuf, String)>>,
    focus_handle: FocusHandle,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl QuickOpenModal {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_inner(bridge, false, cx)
    }

    pub fn new_inline_preview(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_inner(bridge, true, cx)
    }

    fn new_inner(
        bridge: Entity<RuntimeBridge>,
        inline_preview_mode: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = bridge.read(cx).theme();
        let this_weak = cx.entity().downgrade();
        let input = cx.new(|cx| {
            StudioTextInput::new("quick-open-input", "Jump to file...", t, cx)
                .with_monospace(true)
                .on_change({
                    let weak = this_weak.clone();
                    move |val, _, cx| {
                        let _ = weak.update(cx, |m, cx| {
                            m.query = val.to_string();
                            m.selected_idx = 0;
                            cx.notify();
                        });
                    }
                })
                .on_submit({
                    let weak = this_weak.clone();
                    move |_, _, cx| {
                        let _ = weak.update(cx, |m, cx| {
                            m.accept_selected(cx);
                        });
                    }
                })
                .on_cancel({
                    let weak = this_weak.clone();
                    move |_, cx| {
                        let _ = weak.update(cx, |m, cx| {
                            m.bridge.update(cx, |b, cx| b.close_quick_open(cx));
                        });
                    }
                })
        });

        let (initial_key, initial_theme_variant) =
            bridge.read_with(cx, |b, _| (b.quick_open_observer_key(), b.theme_variant));
        cx.observe(&bridge, |this, b, cx| {
            let (key, t) = b.read_with(cx, |br, _| (br.quick_open_observer_key(), br.theme()));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.input.update(cx, |inp, cx| inp.set_theme(t, cx));
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            inline_preview_mode,
            input,
            query: String::new(),
            selected_idx: 0,
            scroll_handle: UniformListScrollHandle::new(),
            cached_tree_rev: Cell::new(None),
            cached_all_files: RefCell::new(Vec::new()),
            focus_handle: cx.focus_handle(),
            last_observer_key: initial_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.clear();
        self.selected_idx = 0;
        self.input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    pub fn filtered_matches(&self, cx: &App) -> Vec<(String, String)> {
        let b = self.bridge.read(cx);
        let rev = b.file_tree_revision;
        if self.cached_tree_rev.get() != Some(rev) {
            let collected = b
                .file_tree
                .root
                .as_ref()
                .map(collect_workspace_files)
                .unwrap_or_default();
            *self.cached_all_files.borrow_mut() = collected;
            self.cached_tree_rev.set(Some(rev));
        }
        let cached = self.cached_all_files.borrow();
        rank_quick_open_files(cached.as_slice(), &self.query)
    }

    fn accept_selected(&mut self, cx: &mut Context<Self>) {
        let matches = self.filtered_matches(cx);
        if let Some((path, _)) = matches.get(self.selected_idx).or_else(|| matches.first()) {
            let target = path.clone();
            let inline_preview = self.inline_preview_mode;
            self.bridge.update(cx, |b, cx| {
                if inline_preview {
                    b.open_file_preview(&target, false, FilePreviewMode::Preview, cx);
                } else {
                    b.open_file_tab(&target, cx);
                }
                b.close_quick_open(cx);
            });
        } else {
            self.bridge.update(cx, |b, cx| b.close_quick_open(cx));
        }
    }

    fn on_up(&mut self, _: &QuickOpenUp, _window: &mut Window, cx: &mut Context<Self>) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
        self.scroll_handle
            .scroll_to_item(self.selected_idx, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on_down(&mut self, _: &QuickOpenDown, _window: &mut Window, cx: &mut Context<Self>) {
        let len = self.filtered_matches(cx).len();
        if len > 0 {
            self.selected_idx = (self.selected_idx + 1).min(len - 1);
            self.scroll_handle
                .scroll_to_item(self.selected_idx, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn on_accept(&mut self, _: &QuickOpenAccept, _window: &mut Window, cx: &mut Context<Self>) {
        self.accept_selected(cx);
    }

    fn on_cancel(&mut self, _: &QuickOpenCancel, _window: &mut Window, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| b.close_quick_open(cx));
    }
}

impl Focusable for QuickOpenModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for QuickOpenModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.bridge.read(cx).theme();
        let matches = self.filtered_matches(cx);
        let selected_idx = self.selected_idx.min(matches.len().saturating_sub(1));
        let bridge_for_backdrop = self.bridge.clone();

        let body = div()
            .id("quick-open-modal-body")
            .key_context("QuickOpenModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_accept))
            .on_action(cx.listener(Self::on_cancel))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(SPACE_3))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(StudioIcon::Search, ICON_MD, t.ink_muted))
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(
                        div()
                            .id("quick-open-esc-btn")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.85))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.close_quick_open(cx));
                            }))
                            .child(StudioKeycap::render(t, "ESC")),
                    ),
            )
            .child(if matches.is_empty() {
                div().flex_1().child(StudioEmptyState::render(
                    t,
                    StudioIcon::Search,
                    "No matching files",
                    "Try a different filename or path fragment.",
                    None,
                ))
            } else {
                let count = matches.len();
                div().flex_1().min_h_0().p(px(SPACE_2)).child(
                    uniform_list(
                        "quick-open-results",
                        count,
                        cx.processor(move |_this, range: Range<usize>, _window, _cx| {
                            range
                                .map(|idx| {
                                    let (path, dir_tag) = &matches[idx];
                                    let is_selected = idx == selected_idx;
                                    let target = path.clone();
                                    let file_name = path
                                        .rsplit_once('/')
                                        .map(|(_, f)| f.to_string())
                                        .unwrap_or_else(|| path.clone());
                                    div()
                                        .id(("quick-open-row", idx))
                                        .w_full()
                                        .h(px(30.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(if is_selected {
                                            t.surface_active
                                        } else {
                                            t.surface_floating
                                        })
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_2))
                                        .on_click(_cx.listener(move |this, _, _, cx| {
                                            let inline_preview = this.inline_preview_mode;
                                            this.bridge.update(cx, |b, cx| {
                                                if inline_preview {
                                                    b.open_file_preview(
                                                        &target,
                                                        false,
                                                        FilePreviewMode::Preview,
                                                        cx,
                                                    );
                                                } else {
                                                    b.open_file_tab(&target, cx);
                                                }
                                                b.close_quick_open(cx);
                                            });
                                        }))
                                        .child(icon(
                                            StudioIcon::File,
                                            ICON_SM,
                                            if is_selected { t.pyrite } else { t.ink_muted },
                                        ))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(TYPE_UI))
                                                .font_weight(if is_selected {
                                                    FontWeight::MEDIUM
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if is_selected {
                                                    t.ink_bright
                                                } else {
                                                    t.ink_primary
                                                })
                                                .child(file_name),
                                        )
                                        .when(!dir_tag.is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_META))
                                                    .text_color(t.ink_muted)
                                                    .child(dir_tag.clone()),
                                            )
                                        })
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&self.scroll_handle)
                    .size_full(),
                )
            });

        StudioModal::render(
            "quick-open-modal",
            t,
            560.0,
            400.0,
            body.into_any_element(),
            move |_, _, cx| {
                bridge_for_backdrop.update(cx, |b, cx| b.close_quick_open(cx));
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skarn_protocol::WorkspacePath;

    fn sample_tree() -> FileTreeNodeDto {
        FileTreeNodeDto {
            path: WorkspacePath::new("src").expect("ws"),
            name: "root".into(),
            kind: FileTreeNodeKind::Directory,
            children: vec![
                FileTreeNodeDto {
                    path: WorkspacePath::new("src").expect("ws"),
                    name: "src".into(),
                    kind: FileTreeNodeKind::Directory,
                    children: vec![FileTreeNodeDto {
                        path: WorkspacePath::new("src/main.rs").expect("ws"),
                        name: "main.rs".into(),
                        kind: FileTreeNodeKind::File,
                        children: vec![],
                    }],
                },
                FileTreeNodeDto {
                    path: WorkspacePath::new("README.md").expect("ws"),
                    name: "README.md".into(),
                    kind: FileTreeNodeKind::File,
                    children: vec![],
                },
            ],
        }
    }

    #[test]
    fn flatten_respects_expanded_dirs_and_git_badges() {
        let root = sample_tree();
        let mut expanded = HashSet::new();
        let mut git = HashMap::new();
        git.insert("src/main.rs".to_string(), 'M');

        let collapsed = flatten_file_tree(&root, &expanded, &git);
        assert_eq!(collapsed.len(), 2);
        assert_eq!(collapsed[0].name, "src");
        assert!(!collapsed[0].is_expanded);

        expanded.insert("src".to_string());
        let open = flatten_file_tree(&root, &expanded, &git);
        assert_eq!(open.len(), 3);
        assert_eq!(open[1].path, "src/main.rs");
        assert_eq!(open[1].depth, 1);
        assert_eq!(open[1].git_letter, Some('M'));
    }

    #[test]
    fn collect_and_fuzzy_find_matches_nested_file() {
        let root = sample_tree();
        let files = collect_workspace_files(&root);
        let hits = skarn_fs::fuzzy::fuzzy_find("mnrs", &files);
        assert_eq!(hits.len(), 1);
        assert_eq!(skarn_fs::fuzzy::display_path(&hits[0].path), "src/main.rs");
    }

    #[gpui::test]
    async fn explorer_context_menu_dispatches_preview_and_chat_actions(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("src")).expect("mkdir src");
        std::fs::write(ws.join("src/main.rs"), "fn main() {}\n").expect("write main.rs");

        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(360.0), px(420.0)),
        };
        let ws_str = ws.to_string_lossy().into_owned();
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.open_folder_at(ws_str.clone(), cx);
                        });
                        cx.new(|cx| ExplorerPaneView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open explorer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let explorer = window.root(&mut vcx).expect("explorer root");
        let bridge = explorer.read_with(&vcx, |e, _| e.bridge.clone());

        let row = FlatTreeRow {
            path: "src/main.rs".into(),
            name: "main.rs".into(),
            depth: 1,
            is_dir: false,
            is_expanded: false,
            is_ignored: false,
            git_letter: Some('M'),
        };

        // Path traversal must be rejected.
        explorer.read_with(&vcx, |e, cx| {
            assert!(e.safe_resolve_in_workspace("../outside.txt", cx).is_none());
        });

        // Right-click opens menu and dispatches Open in Preview.
        let menu = vcx.update(|window, cx| {
            explorer.update(cx, |e, cx| {
                e.open_row_context_menu(&row, gpui::point(px(300.0), px(390.0)), window, cx);
                e.context_menu.clone().expect("menu opened")
            })
        });
        vcx.update(|window, cx| {
            menu.update(cx, |m, cx| {
                assert!(m.trigger_by_id("exp-open-preview", window, cx));
            });
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b
                .file_preview
                .as_ref()
                .map(|fp| fp.rel_path.clone())),
            Some("src/main.rs".to_string())
        );

        // Right-click dispatches Add to Chat (@file).
        let menu2 = vcx.update(|window, cx| {
            explorer.update(cx, |e, cx| {
                e.open_row_context_menu(&row, gpui::point(px(120.0), px(120.0)), window, cx);
                e.context_menu.clone().expect("menu opened")
            })
        });
        vcx.update(|window, cx| {
            menu2.update(cx, |m, cx| {
                assert!(m.trigger_by_id("exp-add-chat", window, cx));
            });
        });
        let queued = bridge.update(&mut vcx, |b, _| b.take_composer_context());
        assert_eq!(queued.as_deref(), Some("@src/main.rs"));
    }

    #[test]
    fn quick_open_ranks_source_files_above_binary_fonts() {
        let files = vec![
            (
                PathBuf::from("assets/fonts/CommitMono.otf"),
                "assets/fonts".into(),
            ),
            (
                PathBuf::from("assets/fonts/Inter.ttf"),
                "assets/fonts".into(),
            ),
            (
                PathBuf::from("assets/fonts/Mono.woff2"),
                "assets/fonts".into(),
            ),
            (PathBuf::from("assets/icon.ico"), "assets".into()),
            (PathBuf::from("assets/logo.png"), "assets".into()),
            (PathBuf::from("bin/tool.exe"), "bin".into()),
            (PathBuf::from("bin/lib.dll"), "bin".into()),
            (PathBuf::from("src/main.rs"), "src".into()),
            (PathBuf::from("README.md"), "".into()),
            (PathBuf::from("Cargo.toml"), "".into()),
        ];

        // Empty query puts source/config/markdown strictly ahead of all binary assets.
        let empty_ranked = rank_quick_open_files(&files, "");
        let top_three: Vec<&str> = empty_ranked
            .iter()
            .take(3)
            .map(|(p, _)| p.as_str())
            .collect();
        assert!(
            top_three.contains(&"Cargo.toml")
                && top_three.contains(&"README.md")
                && top_three.contains(&"src/main.rs"),
            "expected source/config/markdown in top 3, got {empty_ranked:?}"
        );
        for (path, _) in empty_ranked.iter().skip(3) {
            assert!(
                is_binary_asset_path(path),
                "expected only binary assets after source/config/md, got {path}"
            );
        }

        // Fuzzy query matching both font and source still ranks `.rs` ahead of `.otf`/`.ttf`.
        let fuzzy_ranked = rank_quick_open_files(&files, "m");
        let first_binary_idx = fuzzy_ranked
            .iter()
            .position(|(p, _)| is_binary_asset_path(p))
            .expect("binary matches present");
        let last_text_idx = fuzzy_ranked
            .iter()
            .rposition(|(p, _)| !is_binary_asset_path(p))
            .expect("text matches present");
        assert!(
            last_text_idx < first_binary_idx,
            "all text matches must rank above binary assets: {fuzzy_ranked:?}"
        );
    }

    #[gpui::test]
    async fn explorer_empty_state_callout_never_collapses_at_260px_and_320px(
        cx: &mut gpui::TestAppContext,
    ) {
        for width in [260.0_f32, 320.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(420.0)),
            };
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            cx.new(|cx| ExplorerPaneView::new(bridge, cx))
                        },
                    )
                })
                .await
                .expect("open narrow explorer window");

            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            crate::ui::primitives::begin_row_bounds_capture();
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
            let rows = crate::ui::primitives::take_row_bounds_capture();
            let callout = rows
                .iter()
                .find(|r| r.label.contains("No project open"))
                .expect("explorer empty callout captured");
            let card = callout.card.expect("card bounds");
            let text_col = callout.text_col.expect("text_col bounds");
            assert!(
                f32::from(card.right()) <= width + 0.5,
                "explorer@{width}: callout overflowed (card={card:?})"
            );
            assert!(
                f32::from(text_col.size.width) >= width - 96.0,
                "explorer@{width}: text column collapsed to {:?}",
                text_col.size.width
            );
        }
    }
}
