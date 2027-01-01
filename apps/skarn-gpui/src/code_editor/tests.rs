#[cfg(test)]
mod cases {
    use gpui::{div, prelude::*, px};
    use skarn_core::Position;
    use skarn_protocol::BufferId;

    use crate::runtime_bridge::RuntimeBridge;

    use super::super::{register_editor_keybindings, CodeEditorView, EditorTabDoc};

    #[test]
    fn buffer_edit_undo_redo_and_auto_indent_work_cleanly() {
        let snap = skarn_protocol::BufferSnapshotDto {
            buffer_id: BufferId::new("b1").expect("id"),
            path: skarn_protocol::WorkspacePath::new("src/lib.rs").expect("path"),
            language: "rust".into(),
            text: "fn main() {\n    let x = 1;\n}".into(),
            version: 1,
            dirty: false,
            selection: None,
        };
        let mut doc = EditorTabDoc::from_snapshot(&snap);
        assert!(!doc.is_dirty());

        doc.cursor = Position::new(1, 14);
        doc.anchor = doc.cursor;
        doc.insert_newline_auto_indent();
        assert_eq!(doc.buffer.line(2).as_deref(), Some("    "));
        assert!(doc.is_dirty());

        doc.replace_selection("let y = 2;");
        assert!(doc.buffer.text().contains("    let y = 2;"));

        assert!(doc.undo());
        assert!(!doc.buffer.text().contains("let y = 2;"));
        assert!(doc.redo());
        assert!(doc.buffer.text().contains("let y = 2;"));

        doc.saved_text = doc.buffer.text();
        assert!(!doc.is_dirty());
    }

    #[gpui::test]
    async fn code_editor_empty_buffer_hides_status_coords_and_encoding(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(480.0), px(240.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_editor_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        cx.new(|cx| CodeEditorView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open code editor window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        assert!(
            vcx.debug_bounds("code-editor-status-meta").is_none(),
            "empty editor must hide Ln/Col, language, and UTF-8 metadata"
        );
        for (name, prod) in [
            ("mod.rs", include_str!("mod.rs")),
            ("doc.rs", include_str!("doc.rs")),
            ("input.rs", include_str!("input.rs")),
            ("viewport.rs", include_str!("viewport.rs")),
        ] {
            assert!(
                !prod.contains("\"UTF-8\""),
                "code_editor/{name} must not hardcode UTF-8 when encoding is unknown"
            );
        }
    }
}
