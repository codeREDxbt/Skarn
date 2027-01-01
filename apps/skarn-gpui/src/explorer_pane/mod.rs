//! Studio v3 Virtualized File Tree Explorer & `Ctrl+P` Quick Open Modal.
//!
//! Backed directly by `SkarnRuntime`'s `FileTreeDto`, `skarn_git::FileStatus`
//! indicators (`M`, `A`, `U`, `D`, `R`), and `skarn_fs::fuzzy::fuzzy_find`.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{actions, prelude::*, App, Bounds, Context, Entity, KeyBinding, Pixels};
use skarn_protocol::{FileTreeNodeDto, FileTreeNodeKind};

use crate::runtime_bridge::RuntimeBridge;
use crate::ui::{StudioContextMenu, StudioTextInput};

mod quick_open;
mod render;
mod row_actions;
#[cfg(test)]
mod tests;

pub use quick_open::QuickOpenModal;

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

    fn toggle_dir(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_string());
        }
        cx.notify();
    }
}
