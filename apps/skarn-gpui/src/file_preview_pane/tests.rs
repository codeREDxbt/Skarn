#[cfg(test)]
mod cases {
    use std::sync::Arc;

    use gpui::{div, px, AppContext};

    use crate::runtime_bridge::{FilePreviewMode, RuntimeBridge};

    use super::super::{
        is_markdown_path, language_for_path, read_workspace_file_safe, split_leaf_and_dir,
        FilePreviewPaneView,
    };

    impl FilePreviewPaneView {
        pub fn loaded_content(&self) -> &str {
            &self.content
        }

        pub fn loaded_is_markdown(&self) -> bool {
            self.is_markdown
        }
    }

    #[test]
    fn splits_leaf_and_directory_cleanly() {
        assert_eq!(
            split_leaf_and_dir("src/ui/context_menu.rs"),
            ("context_menu.rs", Some("src/ui"))
        );
        assert_eq!(split_leaf_and_dir("README.md"), ("README.md", None));
    }

    #[test]
    fn detects_markdown_and_source_languages() {
        assert!(is_markdown_path("docs/plan.md", None));
        assert!(is_markdown_path("snippet", Some("mdx")));
        assert!(!is_markdown_path("src/main.rs", None));
        assert_eq!(language_for_path("src/main.rs", None), Some("rust"));
        assert_eq!(language_for_path("Cargo.toml", None), Some("toml"));
        assert_eq!(language_for_path("package.json", None), Some("json"));
    }

    #[test]
    fn safe_read_blocks_path_traversal_outside_workspace() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        std::fs::write(dir.path().join("secret.txt"), "nope").expect("write secret");
        let err = read_workspace_file_safe(&ws.to_string_lossy(), "../secret.txt")
            .expect_err("must reject traversal");
        assert!(
            err.contains("outside active workspace"),
            "unexpected err: {err}"
        );
    }

    #[test]
    fn binary_preview_preserves_validated_path_and_rejects_oversize_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.bin");
        let root = dir.path().to_string_lossy();
        for bytes in [[0, 1], [0xff, 1]] {
            std::fs::write(&path, bytes).unwrap();
            let (actual, text, _, len) = read_workspace_file_safe(&root, "data.bin").unwrap();
            assert_eq!(actual, path.canonicalize().unwrap());
            assert!(text.is_none());
            assert_eq!(len, 2);
        }
        std::fs::File::create(&path)
            .unwrap()
            .set_len(2 * 1024 * 1024 + 1)
            .unwrap();
        assert!(read_workspace_file_safe(&root, "data.bin")
            .unwrap_err()
            .contains("too large"));
    }

    #[gpui::test]
    async fn preview_pane_switches_between_markdown_code_and_diff_and_refreshes_live(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("repo");
        std::fs::create_dir_all(ws.join("src")).expect("mkdir src");
        std::fs::write(ws.join("README.md"), "# Hello Skarn\n\n- Item 1\n").expect("write md");
        std::fs::write(ws.join("src/lib.rs"), "pub fn greet() -> i32 { 42 }\n").expect("write rs");

        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(460.0), px(520.0)),
        };
        let ws_str = ws.to_string_lossy().into_owned();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.open_folder_at(ws_str.clone(), cx);
                            b.open_file_preview("README.md", false, FilePreviewMode::Preview, cx);
                        });
                        cx.new(|cx| FilePreviewPaneView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open preview window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let pane = window.root(&mut vcx).expect("preview root");
        let bridge = pane.read_with(&vcx, |p, _| p.bridge.clone());

        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        pane.read_with(&vcx, |p, _| {
            assert!(p.loaded_is_markdown());
            assert!(p.loaded_content().contains("Hello Skarn"));
        });

        // A pending reload must never overwrite the next file's contents.
        pane.update(&mut vcx, |p, cx| p.sync_from_bridge(true, cx));
        // Switch to source code file and toggle Preview -> Diff -> Preview.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_file_preview("src/lib.rs", false, FilePreviewMode::Preview, cx);
            });
        });
        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        pane.read_with(&vcx, |p, _| {
            assert!(!p.loaded_is_markdown());
            assert!(p.loaded_content().contains("pub fn greet()"));
        });

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_file_preview_mode(FilePreviewMode::Diff, cx);
            });
        });
        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.file_preview.as_ref().map(|fp| fp.mode)),
            Some(FilePreviewMode::Diff)
        );

        // Live refresh when file changes on disk.
        std::fs::write(ws.join("src/lib.rs"), "pub fn greet() -> i32 { 99 }\n").expect("update rs");
        vcx.update(|_, cx| {
            pane.update(cx, |p, cx| p.sync_from_bridge(true, cx));
        });
        vcx.run_until_parked();
        pane.read_with(&vcx, |p, _| {
            assert!(p.loaded_content().contains("99"));
        });
    }
}
