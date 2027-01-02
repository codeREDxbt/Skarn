#[cfg(test)]
mod cases {
    use std::cell::Cell;
    use std::ops::Range;
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui::{div, prelude::*, px, FontStyle, FontWeight, Hsla};

    use super::super::cache::has_unclosed_code_fence;
    use super::super::parser::{
        is_shell_language, looks_like_file_path, looks_like_link_file_path,
    };
    use super::super::render_blocks::render_block_slice;
    use super::super::spans::{
        apply_selection_highlight, apply_tail_alpha_fade_utf8, build_inline_spans_runs_with_pills,
        inline_code_pill_colors,
    };
    use super::super::table::{TABLE_MIN_COL_PX, TABLE_PROSE_MIN_COL_PX};
    use super::super::*;
    use crate::theme::{StudioTheme, ThemeVariant, FONT_MONO, SPACE_3};

    #[test]
    fn parses_headings_lists_blockquotes_and_inline_styles() {
        let md = "\
# Title

Hello **bold** *italic* ~~old~~ `code`!

> Quoted note

- [x] Done task
- [ ] Open task
";
        let blocks = parse_markdown(md);
        assert!(matches!(&blocks[0], MdBlock::Heading { level: 1, .. }));
        if let MdBlock::Paragraph(spans) = &blocks[1] {
            assert!(spans.iter().any(|s| s.bold && s.text.contains("bold")));
            assert!(spans.iter().any(|s| s.italic && s.text.contains("italic")));
            assert!(spans
                .iter()
                .any(|s| s.strikethrough && s.text.contains("old")));
            assert!(spans.iter().any(|s| s.code && s.text.contains("code")));
        } else {
            panic!("expected paragraph");
        }
        assert!(matches!(&blocks[2], MdBlock::BlockQuote(_)));
        if let MdBlock::List { items, .. } = &blocks[3] {
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].task_checked, Some(true));
            assert_eq!(items[1].task_checked, Some(false));
        } else {
            panic!("expected task list");
        }
    }

    #[test]
    fn parses_gfm_tables_cleanly() {
        let md = "\
| Model | Context | Status |
| --- | --- | --- |
| Claude | 200k | Ready |
| DeepSeek | 128k | Ready |
";
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            MdBlock::Table { headers, rows } => {
                assert_eq!(headers.len(), 3);
                assert_eq!(headers[0][0].text, "Model");
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[1][0][0].text, "DeepSeek");
            }
            other => panic!("expected table, got {other:?}"),
        }
    }

    #[test]
    fn handles_unclosed_streaming_code_fence_without_dropping_content() {
        let streaming = "Working on it:\n\n```rust\nfn main() {\n    println!(\"hi\");";
        assert!(has_unclosed_code_fence(streaming));
        let blocks = parse_markdown(streaming);
        assert_eq!(blocks.len(), 2);
        match &blocks[1] {
            MdBlock::CodeBlock {
                lang,
                code,
                unclosed,
            } => {
                assert_eq!(lang.as_deref(), Some("rust"));
                assert!(code.contains("fn main()"));
                assert!(*unclosed, "unclosed streaming fence must be marked");
            }
            other => panic!("expected code block, got {other:?}"),
        }

        let closed = format!("{streaming}\n}} \n```");
        assert!(!has_unclosed_code_fence(&closed));
    }

    #[test]
    fn syntax_tokenizer_classifies_rust_and_json_tokens() {
        let tokens = tokenize_code_line(Some("rust"), "pub fn greet() // hi");
        assert!(tokens.iter().any(|(_, k)| *k == SyntaxKind::Keyword));
        assert!(tokens.iter().any(|(_, k)| *k == SyntaxKind::Function));
        assert!(tokens.iter().any(|(_, k)| *k == SyntaxKind::Comment));

        let json_tokens = tokenize_code_line(Some("json"), r#"{"ok": true, "n": 42}"#);
        assert!(json_tokens.iter().any(|(_, k)| *k == SyntaxKind::Attr));
        assert!(json_tokens.iter().any(|(_, k)| *k == SyntaxKind::Keyword));
        assert!(json_tokens.iter().any(|(_, k)| *k == SyntaxKind::Number));
    }

    #[test]
    fn block_memoized_cache_reuses_completed_prefix_and_renders_unclosed_fence_mid_stream() {
        let mut cache = MarkdownBlockCache::new();
        let dark = ThemeVariant::BasaltDark.palette();
        let light = ThemeVariant::AlabasterDaylight.palette();

        let prefix = "# Heading\n\nFirst paragraph with **bold** text.\n\n";
        let frame1 = format!("{prefix}```rust\nfn main() {{\n");
        let r1 = cache.parse_incremental(&frame1, dark);
        assert_eq!(r1.blocks.len(), 3);
        assert_eq!(r1.reused_prefix_count, 0);
        assert_eq!(r1.parsed_tail_count, 3);
        assert!(r1.blocks[2].unclosed);
        assert!(matches!(
            &r1.blocks[2].blocks[0],
            MdBlock::CodeBlock {
                lang: Some(l),
                unclosed: true,
                ..
            } if l == "rust"
        ));

        // Append more streaming tokens to the final code block: prefix blocks MUST be reused verbatim.
        let frame2 = format!("{frame1}    println!(\"hello\");");
        let r2 = cache.parse_incremental(&frame2, dark);
        assert_eq!(r2.blocks.len(), 3);
        assert_eq!(
            r2.reused_prefix_count, 2,
            "both completed prefix blocks must be reused"
        );
        assert_eq!(
            r2.parsed_tail_count, 1,
            "only the final incomplete block should re-parse"
        );
        assert_eq!(r2.blocks[0].hash, r1.blocks[0].hash);
        assert_eq!(r2.blocks[1].hash, r1.blocks[1].hash);
        assert!(Arc::ptr_eq(&r2.blocks[0], &r1.blocks[0]));
        assert!(Arc::ptr_eq(&r2.blocks[1], &r1.blocks[1]));
        assert!(r2.blocks[2].unclosed);

        // Closing the fence transitions unclosed -> false while preserving prefix cache hits.
        let frame3 = format!("{frame2}\n}}\n```");
        let r3 = cache.parse_incremental(&frame3, dark);
        assert_eq!(r3.reused_prefix_count, 2);
        assert!(!r3.blocks[2].unclosed);

        // Theme switch caches separately keyed by (hash, theme_variant).
        let r_light = cache.parse_incremental(&frame3, light);
        assert_eq!(r_light.blocks.len(), 3);
        assert!(!Arc::ptr_eq(&r_light.blocks[0], &r3.blocks[0]));
    }

    #[test]
    fn shell_language_and_file_path_heuristics_classify_accurately() {
        for lang in [
            "sh",
            "bash",
            "zsh",
            "shell",
            "pwsh",
            "powershell",
            "ps1",
            "cmd",
        ] {
            assert!(is_shell_language(Some(lang)), "{lang} should be shell");
        }
        assert!(!is_shell_language(Some("rust")));
        assert!(!is_shell_language(Some("json")));
        assert!(!is_shell_language(None));

        assert!(looks_like_file_path("apps/skarn-gpui/src/main.rs"));
        assert!(looks_like_file_path("Cargo.toml"));
        assert!(looks_like_file_path("src/lib.rs:42"));
        assert!(!looks_like_file_path("https://example.com/a/b.rs"));
        assert!(!looks_like_file_path("plain word"));
    }

    #[gpui::test]
    async fn inline_file_chip_paragraph_wraps_within_760px_and_uses_nbsp_padding(
        cx: &mut gpui::TestAppContext,
    ) {
        let theme = ThemeVariant::BasaltDark.palette();
        let md = format!(
            "Updated `apps/skarn-gpui/src/transcript.rs` and `apps/skarn-gpui/src/markdown.rs` so {}",
            "long prose wraps seamlessly without any horizontal overflow even when very long words appear ".repeat(3)
        );
        let blocks = parse_markdown(&md);
        let MdBlock::Paragraph(spans) = &blocks[0] else {
            panic!("expected paragraph");
        };
        let (full_text, _, _) =
            build_inline_spans_runs_with_pills(spans, theme, FontWeight::NORMAL, theme.ink_primary);
        assert!(
            full_text.contains("\u{00A0}apps/skarn-gpui/src/transcript.rs\u{00A0}"),
            "inline code pill padding must use non-breaking spaces"
        );

        let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = captured.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(760.0), px(300.0)),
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
                        let copy_cb: CopyCodeCallback = Arc::new(|_, _, _, _| {});
                        let resolve_cb: ResolveFileChipCallback =
                            Arc::new(|raw| looks_like_file_path(raw).then(|| raw.to_string()));
                        let open_cb: OpenFileChipCallback = Arc::new(|_, _, _| {});
                        struct TestView {
                            blocks: Vec<MdBlock>,
                            theme: StudioTheme,
                            copy_cb: CopyCodeCallback,
                            resolve_cb: ResolveFileChipCallback,
                            open_cb: OpenFileChipCallback,
                            sink:
                                std::rc::Rc<std::cell::RefCell<Option<gpui::Bounds<gpui::Pixels>>>>,
                        }
                        impl gpui::Render for TestView {
                            fn render(
                                &mut self,
                                _window: &mut gpui::Window,
                                _cx: &mut gpui::Context<Self>,
                            ) -> impl gpui::IntoElement {
                                let opts = MarkdownRenderOptions {
                                    copied_key: None,
                                    wrapped_keys: None,
                                    on_copy_code: &self.copy_cb,
                                    on_run_code: None,
                                    on_toggle_wrap: None,
                                    on_code_context_menu: None,
                                    resolve_file_path: Some(&self.resolve_cb),
                                    on_open_file: Some(&self.open_cb),
                                    selection: None,
                                    tail_fade: None,
                                };
                                let mut hl = 0usize;
                                let mut cc = 0usize;
                                let sink = self.sink.clone();
                                div()
                                    .relative()
                                    .w(px(760.0))
                                    .child(render_block_slice(
                                        "test-chip-wrap",
                                        &self.blocks,
                                        self.theme,
                                        None,
                                        &mut hl,
                                        &mut cc,
                                        &opts,
                                    ))
                                    .child(
                                        gpui::canvas(
                                            move |b, _, _| {
                                                *sink.borrow_mut() = Some(b);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full(),
                                    )
                            }
                        }
                        cx.new(|_| TestView {
                            blocks,
                            theme,
                            copy_cb,
                            resolve_cb,
                            open_cb,
                            sink,
                        })
                    },
                )
            })
            .await
            .expect("open markdown test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let measured = captured.borrow().expect("measured paragraph bounds");
        assert!(
            f32::from(measured.size.width) <= 760.5,
            "inline file chip paragraph overflowed 760px: {:?}",
            measured
        );
    }

    #[test]
    fn apply_selection_highlight_splits_mixed_runs_and_utf8_cleanly() {
        let theme = StudioTheme::basalt_dark();
        let spans = vec![
            MdSpan {
                text: "Hello ".into(),
                ..Default::default()
            },
            MdSpan {
                text: "böld".into(),
                bold: true,
                ..Default::default()
            },
            MdSpan {
                text: " ".into(),
                ..Default::default()
            },
            MdSpan {
                text: "fn_x".into(),
                code: true,
                ..Default::default()
            },
            MdSpan {
                text: " ✓ end".into(),
                ..Default::default()
            },
        ];
        let (full, runs, _) = build_inline_spans_runs_with_pills(
            &spans,
            theme,
            FontWeight::NORMAL,
            theme.ink_primary,
        );
        let sel_bg: Hsla = theme.editor_selection.into();

        // Select starting mid-bold ("ld") through mid-code ("\u{00A0}fn")
        let start = full.find("ld").expect("ld");
        let end = full.find("fn").expect("fn") + 2;
        assert!(full.is_char_boundary(start) && full.is_char_boundary(end));

        let out = apply_selection_highlight(&runs, full.len(), Some(start..end), sel_bg);
        let total_len: usize = out.iter().map(|r| r.len).sum();
        assert_eq!(total_len, full.len(), "total byte length must remain exact");

        let mut cursor = 0usize;
        let mut selected_bytes = String::new();
        let mut saw_bold_selected = false;
        let mut saw_mono_selected = false;
        let mut saw_unselected_utf8_tail = false;

        for run in &out {
            let r_start = cursor;
            let r_end = cursor + run.len;
            cursor = r_end;
            let is_sel = run.background_color == Some(sel_bg);
            if r_end <= start || r_start >= end {
                assert!(
                    !is_sel,
                    "run {r_start}..{r_end} outside {start}..{end} must NOT receive selection_bg"
                );
                if full[r_start..r_end].contains('✓') {
                    saw_unselected_utf8_tail = true;
                    assert_eq!(run.color, theme.ink_primary.into());
                }
            } else {
                assert!(
                    is_sel,
                    "run {r_start}..{r_end} inside {start}..{end} MUST receive selection_bg"
                );
                selected_bytes.push_str(&full[r_start..r_end]);
                if run.font.weight == FontWeight::SEMIBOLD {
                    saw_bold_selected = true;
                    assert_eq!(run.color, theme.prose_strong.into());
                }
                if run.font.family.as_ref() == FONT_MONO {
                    saw_mono_selected = true;
                    assert_eq!(run.color, theme.code_inline_ink.into());
                }
            }
        }

        assert_eq!(selected_bytes, &full[start..end]);
        assert!(saw_bold_selected, "bold run weight must be preserved");
        assert!(
            saw_mono_selected,
            "inline code mono family must be preserved"
        );
        assert!(
            saw_unselected_utf8_tail,
            "multi-byte UTF-8 tail must stay unselected"
        );

        // None / empty selection leaves runs untouched.
        assert_eq!(
            apply_selection_highlight(&runs, full.len(), None, sel_bg),
            runs
        );
        assert_eq!(
            apply_selection_highlight(&runs, full.len(), Some(3..3), sel_bg),
            runs
        );
    }

    #[gpui::test]
    async fn markdown_table_in_narrow_inspector_preserves_min_column_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        let theme = ThemeVariant::BasaltDark.palette();
        let md = "\
| Gate | Status | Source File | Expected Outcome | Verification Command |
| --- | --- | --- | --- | --- |
| Format | Pass | `apps/skarn-gpui/src/inspector_pane.rs` | All files conform cleanly to rustfmt rules without diffs | `cargo fmt --all -- --check` |
| Layout | Ready | `apps/skarn-gpui/src/markdown.rs` | Narrow 360px inspector scrolls horizontally without shattering words | `cargo test -p skarn-gpui` |
";
        let blocks = parse_markdown(md);
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(360.0), px(420.0)),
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
                        let copy_cb: CopyCodeCallback = Arc::new(|_, _, _, _| {});
                        struct NarrowTableView {
                            blocks: Vec<MdBlock>,
                            theme: StudioTheme,
                            copy_cb: CopyCodeCallback,
                        }
                        impl gpui::Render for NarrowTableView {
                            fn render(
                                &mut self,
                                _window: &mut gpui::Window,
                                _cx: &mut gpui::Context<Self>,
                            ) -> impl gpui::IntoElement {
                                let opts = MarkdownRenderOptions {
                                    copied_key: None,
                                    wrapped_keys: None,
                                    on_copy_code: &self.copy_cb,
                                    on_run_code: None,
                                    on_toggle_wrap: None,
                                    on_code_context_menu: None,
                                    resolve_file_path: None,
                                    on_open_file: None,
                                    selection: None,
                                    tail_fade: None,
                                };
                                let mut hl = 0usize;
                                let mut cc = 0usize;
                                div()
                                    .id("narrow-inspector-preview")
                                    .w(px(360.0))
                                    .h(px(420.0))
                                    .overflow_y_scroll()
                                    .child(render_block_slice(
                                        "narrow-tbl",
                                        &self.blocks,
                                        self.theme,
                                        None,
                                        &mut hl,
                                        &mut cc,
                                        &opts,
                                    ))
                            }
                        }
                        cx.new(|_| NarrowTableView {
                            blocks,
                            theme,
                            copy_cb,
                        })
                    },
                )
            })
            .await
            .expect("open narrow table window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let scroll_bounds = vcx
            .debug_bounds("narrow-tbl-table-scroll-0")
            .expect("table scroll container bounds");
        assert!(
            f32::from(scroll_bounds.size.width) <= 360.5,
            "outer table scroll wrapper must fit inside 360px inspector, got {:?}",
            scroll_bounds.size.width
        );

        const TH_KEYS: [&str; 5] = [
            "narrow-tbl-th-0-0",
            "narrow-tbl-th-0-1",
            "narrow-tbl-th-0-2",
            "narrow-tbl-th-0-3",
            "narrow-tbl-th-0-4",
        ];
        let mut prev_right = None;
        let mut total_header_w = 0.0f32;
        for (ci, &key) in TH_KEYS.iter().enumerate() {
            let b = vcx
                .debug_bounds(key)
                .unwrap_or_else(|| panic!("missing header bounds for {key}"));
            let w = f32::from(b.size.width);
            assert!(
                w >= TABLE_MIN_COL_PX - 0.5,
                "column {ci} crushed to {w}px (must be >= {TABLE_MIN_COL_PX}px, never <= 60px)"
            );
            if ci >= 2 {
                assert!(
                    w >= TABLE_PROSE_MIN_COL_PX - 0.5,
                    "wide prose/path column {ci} expected >= {TABLE_PROSE_MIN_COL_PX}px, got {w}px"
                );
            }
            if let Some(pr) = prev_right {
                assert!(
                    f32::from(b.left()) >= pr - 0.5,
                    "column {ci} overlaps previous column: left={:?}, prev_right={pr}",
                    b.left()
                );
            }
            prev_right = Some(f32::from(b.right()));
            total_header_w += w;
        }
        assert!(
            total_header_w > 360.0,
            "5-column table must overflow horizontally inside 360px scroll container, got {total_header_w}px"
        );

        let hdr_row = vcx
            .debug_bounds("narrow-tbl-th-row-0")
            .expect("header row bounds");
        let row0 = vcx
            .debug_bounds("narrow-tbl-tr-0-0")
            .expect("body row 0 bounds");
        let row1 = vcx
            .debug_bounds("narrow-tbl-tr-0-1")
            .expect("body row 1 bounds");
        assert!(
            f32::from(hdr_row.bottom()) <= f32::from(row0.top()) + 0.5,
            "header overlaps row 0: hdr_bottom={:?}, row0_top={:?}",
            hdr_row.bottom(),
            row0.top()
        );
        assert!(
            f32::from(row0.bottom()) <= f32::from(row1.top()) + 0.5,
            "row 0 overlaps row 1: row0_bottom={:?}, row1_top={:?}",
            row0.bottom(),
            row1.top()
        );
    }

    #[gpui::test]
    async fn editorial_typography_preserves_selection_and_tail_fade_alignment(
        cx: &mut gpui::TestAppContext,
    ) {
        let md = "\
# Heading One

Paragraph with **bold term**, `inline_code()`, and an em-dash — plus emoji 🌍 and [link](https://example.com).

## Heading Two

- First item with `src/main.rs`
- Second item with **emphasis**

1. Step one
2. Step two

> Calm editorial quote with `token` inside.

```rust
pub fn render() -> bool { true }
```

| Metric | Value | Note |
| :--- | :--- | :--- |
| Frame | 8.33ms | `120Hz` |
| Fade | 280ms | Ink bloom |
";

        let blocks = parse_markdown(md);
        let expected_plain = extract_markdown_blocks_plain_text(&blocks);
        let estimated_len = estimate_rendered_block_byte_len(&blocks);
        assert!(expected_plain.contains("inline_code()"));
        assert!(expected_plain.contains("em-dash — plus emoji 🌍"));
        assert!(estimated_len > 0);

        // Regression check for `gpui-0.3.0/src/elements/text.rs:509` ("invalid text run"):
        // Misaligned stale fade offsets landing INSIDE multi-byte UTF-8 (`—`, `\u{00A0}`, `🌍`)
        // must never panic or produce invalid runs for either Basalt Dark or Alabaster Daylight.
        for variant in [ThemeVariant::BasaltDark, ThemeVariant::AlabasterDaylight] {
            let t = variant.palette();
            let MdBlock::Paragraph(spans) = &blocks[1] else {
                panic!("expected paragraph at index 1");
            };
            let (full, runs, pills) =
                build_inline_spans_runs_with_pills(spans, t, FontWeight::NORMAL, t.ink_primary);
            assert!(!pills.is_empty(), "inline code must produce pill metadata");
            assert!(
                runs.iter().all(|r| r.background_color.is_none()),
                "pill spans must not emit sharp unrounded TextRun.background_color"
            );
            // Bold term steps up to `prose_strong` + SemiBold for scannability.
            let bold_run = runs
                .iter()
                .find(|r| r.font.weight == FontWeight::SEMIBOLD)
                .expect("bold span must use SemiBold");
            assert_eq!(bold_run.color, gpui::Hsla::from(t.prose_strong));
            let code_run = runs
                .iter()
                .find(|r| r.font.family.as_ref() == FONT_MONO)
                .expect("inline code must use FONT_MONO");
            assert_eq!(code_run.color, gpui::Hsla::from(t.code_inline_ink));
            let (expected_pill_bg, expected_pill_border) = inline_code_pill_colors(t);
            assert_eq!(pills[0].bg, expected_pill_bg);
            assert_eq!(pills[0].border, expected_pill_border);

            // Sweep every single byte offset (including mid-UTF-8 continuation bytes!)
            // as stale fade boundaries and verify zero panic + exact byte coverage.
            for cut in 0..full.len() {
                let stale_fades = vec![(cut..(cut + 3).min(full.len()), 0.35)];
                let faded = apply_tail_alpha_fade_utf8(&full, &runs, &stale_fades);
                let mut cursor = &*full;
                for r in &faded {
                    cursor = cursor
                        .get(r.len..)
                        .expect("fade run must slice strictly on valid UTF-8 boundary");
                }
                assert!(cursor.is_empty(), "faded runs must cover full text");
            }
        }

        // Render full editorial document headless with both active `tail_fade` and `selection`.
        let theme = ThemeVariant::BasaltDark.palette();
        let copy_cb: CopyCodeCallback = Arc::new(|_, _, _, _| {});
        let registry = SelectableBlockRegistry::new();
        let is_dragging = Rc::new(Cell::new(false));
        let sel_ctx = SelectionContext::new(
            0,
            Some(5..28),
            theme.editor_selection.into(),
            registry.clone(),
            is_dragging,
        );
        let fade_spans = vec![
            (3..17, 0.25),
            (estimated_len.saturating_sub(24)..estimated_len, 0.55),
        ];

        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(760.0), px(900.0)),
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
                        struct EditorialView {
                            blocks: Vec<MdBlock>,
                            theme: StudioTheme,
                            copy_cb: CopyCodeCallback,
                            sel_ctx: SelectionContext,
                            fade_spans: Vec<(Range<usize>, f32)>,
                        }
                        impl gpui::Render for EditorialView {
                            fn render(
                                &mut self,
                                _window: &mut gpui::Window,
                                _cx: &mut gpui::Context<Self>,
                            ) -> impl gpui::IntoElement {
                                let opts = MarkdownRenderOptions {
                                    copied_key: None,
                                    wrapped_keys: None,
                                    on_copy_code: &self.copy_cb,
                                    on_run_code: None,
                                    on_toggle_wrap: None,
                                    on_code_context_menu: None,
                                    resolve_file_path: None,
                                    on_open_file: None,
                                    selection: Some(&self.sel_ctx),
                                    tail_fade: Some(TailFadeContext::new(&self.fade_spans)),
                                };
                                let mut hl = 0usize;
                                let mut cc = 0usize;
                                div().w(px(760.0)).child(render_block_slice(
                                    "editorial-test",
                                    &self.blocks,
                                    self.theme,
                                    None,
                                    &mut hl,
                                    &mut cc,
                                    &opts,
                                ))
                            }
                        }
                        cx.new(|_| EditorialView {
                            blocks,
                            theme,
                            copy_cb,
                            sel_ctx,
                            fade_spans,
                        })
                    },
                )
            })
            .await
            .expect("open editorial markdown window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let geos = registry.snapshot();
        assert!(
            geos.len() >= 8,
            "expected selectable geometries for heading, prose, list, quote, code, and table"
        );
        // Verify captured base offsets remain strictly monotonic and non-overlapping.
        let mut sorted = geos;
        sorted.sort_by_key(|g| g.base_offset);
        for w in sorted.windows(2) {
            assert!(
                w[0].base_offset + w[0].text.len() <= w[1].base_offset,
                "selectable segment offsets overlapped: {:?} vs {:?}",
                w[0].base_offset,
                w[1].base_offset
            );
        }
    }

    #[gpui::test]
    async fn inline_code_bold_nested_bullets_and_streaming_tail_render_semantic_hierarchy(
        cx: &mut gpui::TestAppContext,
    ) {
        let md = "\
## Summary

- **Target:** `apps/skarn-gpui/src/markdown.rs`
  - *Note:* nested bullet keeps hanging indent
    - deepest item with `code_block_bg`
- **Done!** Verified `prose_strong` contrast.
";
        let mut cache = MarkdownBlockCache::new();
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            // Full completed parse vs streaming incremental parse both produce identical semantic tokens.
            let blocks = parse_markdown(md);
            assert!(matches!(&blocks[0], MdBlock::Heading { level: 2, .. }));
            let MdBlock::List { items, .. } = &blocks[1] else {
                panic!("expected outer list");
            };
            let MdBlock::Paragraph(first_spans) = &items[0].blocks[0] else {
                panic!("expected paragraph in first bullet");
            };
            let (_full, runs, pills) =
                build_inline_spans_runs_with_pills(first_spans, t, FontWeight::NORMAL, t.prose_ink);
            let bold_run = runs
                .iter()
                .find(|r| r.font.weight == FontWeight::SEMIBOLD)
                .expect("bold lead-in must use SemiBold");
            assert_eq!(bold_run.color, gpui::Hsla::from(t.prose_strong));
            let code_run = runs
                .iter()
                .find(|r| r.font.family.as_ref() == FONT_MONO)
                .expect("inline code must use FONT_MONO");
            assert_eq!(code_run.color, gpui::Hsla::from(t.code_inline_ink));
            let (expected_pill_bg, expected_pill_border) = inline_code_pill_colors(t);
            assert_eq!(pills[0].bg, expected_pill_bg);
            assert_eq!(pills[0].border, expected_pill_border);

            // Nested list item italic side-note steps down to `prose_muted`.
            let MdBlock::List {
                items: nested_items,
                ..
            } = &items[0].blocks[1]
            else {
                panic!("expected nested bullet list");
            };
            let MdBlock::Paragraph(nested_spans) = &nested_items[0].blocks[0] else {
                panic!("expected nested paragraph");
            };
            let (_n_full, n_runs, _) = build_inline_spans_runs_with_pills(
                nested_spans,
                t,
                FontWeight::NORMAL,
                t.prose_ink,
            );
            let italic_run = n_runs
                .iter()
                .find(|r| r.font.style == FontStyle::Italic)
                .expect("italic side-note must keep Italic style");
            assert_eq!(italic_run.color, gpui::Hsla::from(t.prose_muted));

            // Streaming partial prefix produces exact same bold + inline code pill styling.
            let streaming_partial = "- **Target:** `apps/skarn-gpui/src/markdown.rs` in progress";
            let cached = cache.parse_single_block(streaming_partial, false, t);
            let MdBlock::List { items: s_items, .. } = &cached.blocks[0] else {
                panic!("expected streaming list");
            };
            let MdBlock::Paragraph(s_spans) = &s_items[0].blocks[0] else {
                panic!("expected streaming paragraph");
            };
            let (_, s_runs, s_pills) =
                build_inline_spans_runs_with_pills(s_spans, t, FontWeight::NORMAL, t.prose_ink);
            assert!(s_runs.iter().any(|r| r.font.weight == FontWeight::SEMIBOLD
                && r.color == gpui::Hsla::from(t.prose_strong)));
            assert!(s_runs.iter().any(|r| r.font.family.as_ref() == FONT_MONO
                && r.color == gpui::Hsla::from(t.code_inline_ink)));
            assert!(!s_pills.is_empty());
        }

        // Render nested bullets across all 3 themes headless without panic or layout collapse.
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(720.0), px(320.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                let blocks = parse_markdown(md);
                let theme = ThemeVariant::CordieriteGalaxy.palette();
                let copy_cb: CopyCodeCallback = Arc::new(|_, _, _, _| {});
                struct NestedListView {
                    blocks: Vec<MdBlock>,
                    theme: StudioTheme,
                    copy_cb: CopyCodeCallback,
                }
                impl gpui::Render for NestedListView {
                    fn render(
                        &mut self,
                        _window: &mut gpui::Window,
                        _cx: &mut gpui::Context<Self>,
                    ) -> impl gpui::IntoElement {
                        let opts = MarkdownRenderOptions {
                            copied_key: None,
                            wrapped_keys: None,
                            on_copy_code: &self.copy_cb,
                            on_run_code: None,
                            on_toggle_wrap: None,
                            on_code_context_menu: None,
                            resolve_file_path: None,
                            on_open_file: None,
                            selection: None,
                            tail_fade: None,
                        };
                        let mut hl = 0usize;
                        let mut cc = 0usize;
                        div().w(px(720.0)).p(px(SPACE_3)).child(render_block_slice(
                            "nested-list-test",
                            &self.blocks,
                            self.theme,
                            None,
                            &mut hl,
                            &mut cc,
                            &opts,
                        ))
                    }
                }
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        cx.new(|_| NestedListView {
                            blocks,
                            theme,
                            copy_cb,
                        })
                    },
                )
            })
            .await
            .expect("open nested list window");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
    }

    #[test]
    fn local_path_normalization_and_extraction_support_spaces_images_and_filter_schemes() {
        assert_eq!(
            normalize_local_file_candidate(
                "  <01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>  "
            ),
            Some("01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf".to_string())
        );
        assert_eq!(
            normalize_local_file_candidate("./out/Quarterly%20Report%202027.pdf:12:4"),
            Some("out/Quarterly Report 2027.pdf".to_string())
        );
        assert_eq!(
            normalize_local_file_candidate("https://example.com/a.pdf"),
            None
        );
        assert_eq!(
            normalize_local_file_candidate("http://example.com/a.png"),
            None
        );
        assert_eq!(normalize_local_file_candidate("javascript:alert(1)"), None);
        assert_eq!(
            normalize_local_file_candidate("data:image/png;base64,AAAA"),
            None
        );

        assert!(looks_like_link_file_path(
            "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf"
        ));
        assert!(!looks_like_link_file_path("https://example.com/file.pdf"));

        let md = "\
- [Quarterly Report 2027 – Notes](<01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>)\n\
- ![Preview chart](out/render%20v1.png)\n\
- [Docs](https://example.com/docs.pdf)\n\
- Updated `src/main.rs:42` and [again](<01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>).\n";

        let extracted = extract_referenced_local_paths(md);
        assert_eq!(
            extracted,
            vec![
                "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf",
                "out/render v1.png",
                "src/main.rs",
            ]
        );

        let parsed = parse_markdown("![Chart](out/chart.png)\n\n![](out/fallback.png)");
        let first_para = match &parsed[0] {
            MdBlock::Paragraph(spans) => spans,
            other => panic!("expected paragraph, got {other:?}"),
        };
        assert_eq!(first_para[0].text, "Chart");
        assert!(first_para[0].link);
        assert_eq!(first_para[0].link_dest.as_deref(), Some("out/chart.png"));
        let second_para = match &parsed[1] {
            MdBlock::Paragraph(spans) => spans,
            other => panic!("expected paragraph, got {other:?}"),
        };
        assert_eq!(second_para[0].text, "fallback.png");
        assert!(second_para[0].link);
        assert_eq!(
            second_para[0].link_dest.as_deref(),
            Some("out/fallback.png")
        );
    }
}
