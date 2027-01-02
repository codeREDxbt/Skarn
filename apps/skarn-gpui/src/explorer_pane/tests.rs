#[cfg(test)]
mod cases {
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;

    use gpui::{div, prelude::*, px};
    use skarn_protocol::{FileTreeNodeDto, FileTreeNodeKind, WorkspacePath};

    use crate::runtime_bridge::RuntimeBridge;

    use super::super::{
        collect_workspace_files, flatten_file_tree, is_binary_asset_path, rank_quick_open_files,
        ExplorerPaneView, FlatTreeRow,
    };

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

    #[cfg(unix)]
    #[test]
    fn mutations_resolve_the_parent_but_never_follow_a_symlink_leaf() {
        use super::super::row_actions::resolve_workspace_entry;
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        std::fs::create_dir(&root).unwrap();
        symlink(dir.path(), root.join("link")).unwrap();
        assert_eq!(
            resolve_workspace_entry(&root, "link").unwrap(),
            root.canonicalize().unwrap().join("link")
        );
        assert!(resolve_workspace_entry(&root, "link/outside").is_none());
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
        use super::super::row_actions::resolve_workspace_entry;
        assert!(resolve_workspace_entry(&ws, "../outside.txt").is_none());
        assert!(resolve_workspace_entry(&ws, ".").is_none());
        assert!(resolve_workspace_entry(&ws, "src/main.rs").is_some());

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
