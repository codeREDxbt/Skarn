#[cfg(test)]
mod cases {
    use super::super::*;
    use crate::runtime_bridge::format_reply_quote_block;

    #[test]
    fn detects_at_mentions_and_leading_slash_commands() {
        assert_eq!(detect_at_trigger("@main", 5), Some((0, "main".to_string())));
        assert_eq!(
            detect_at_trigger("check @src/lib", 14),
            Some((6, "src/lib".to_string()))
        );
        assert_eq!(detect_at_trigger("foo@bar.com", 11), None);
        assert_eq!(detect_at_trigger("hello @", 7), Some((6, "".to_string())));

        assert_eq!(detect_slash_trigger("/", 1), Some((0, "".to_string())));
        assert_eq!(
            detect_slash_trigger("/comp", 5),
            Some((0, "comp".to_string()))
        );
        assert_eq!(detect_slash_trigger("/compact extra", 14), None);
        assert_eq!(detect_slash_trigger("not /slash", 10), None);
    }

    #[test]
    fn slash_command_builder_filters_builtins_and_skills() {
        let skills = vec![SkillSourceDto {
            name: "skarn-audit".into(),
            description: Some("Audit visual tokens".into()),
            path: ".agents/skills/skarn-audit/SKILL.md".into(),
            scope: "workspace".into(),
        }];
        let all = build_slash_items("", &skills);
        assert!(all.iter().any(|i| i.command == "/compact"));
        assert!(all.iter().any(|i| i.command == "/deepen"));
        assert!(all.iter().any(|i| i.command == "/skill:skarn-audit"));

        let filtered = build_slash_items("aud", &skills);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].command, "/skill:skarn-audit");
    }

    #[test]
    fn leaf_model_and_compact_reasoning_labels_truncate_cleanly() {
        assert_eq!(
            leaf_model_label("moonshotai/kimi-k3.1-pro"),
            "kimi-k3.1-pro"
        );
        assert_eq!(leaf_model_label("gpt-5"), "gpt-5");
        assert_eq!(compact_reasoning_label("Medium"), "Med");
        assert_eq!(compact_reasoning_label("Minimal"), "Min");
        assert_eq!(compact_reasoning_label("High"), "High");
        assert_eq!(compact_reasoning_label("Max"), "Max");
    }

    #[gpui::test]
    async fn compact_composer_footer_has_zero_overlap_at_360px(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let bounds_opt = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(360.0), px(220.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds_opt)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.selected_model_id = Some("moonshotai/kimi-k3.1-pro".to_string());
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "moonshotai/kimi-k3.1-pro".to_string(),
                                display_name: "moonshotai/kimi-k3.1-pro".to_string(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(128_000),
                                reasoning_capability: skarn_protocol::ReasoningCapabilityDto {
                                    kind: ReasoningKindDto::Levels,
                                    supported_levels: vec![
                                        "low".into(),
                                        "medium".into(),
                                        "high".into(),
                                    ],
                                    default_level: Some("medium".into()),
                                    mandatory: false,
                                    supports_custom_passthrough: false,
                                },
                                supports_vision: false,
                            });
                        });
                        cx.new(|cx| ComposerView::new_compact(bridge, cx))
                    },
                )
            })
            .await
            .expect("open 360px composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(360.0), px(220.0)),
            |_, _| gpui::div(),
        );
        let root = window.root(&mut vcx).expect("composer root");
        let captured = root.read_with(&vcx, |view, _| view.last_footer_bounds.borrow().clone());

        let row = captured.row.expect("footer row bounds");
        let model = captured.model.expect("model bounds");
        let context = captured.context.expect("context bounds");
        let attach = captured.attach.expect("attach image bounds");
        let send = captured.send.expect("send bounds");

        // All controls must sit cleanly inside the 360px row with zero horizontal collision.
        assert!(
            f32::from(model.right()) <= f32::from(context.left()) + 0.5,
            "model {:?} overlapped context {:?}",
            model,
            context
        );
        assert!(
            f32::from(context.right()) <= f32::from(attach.left()) + 0.5,
            "context {:?} overlapped attach {:?}",
            context,
            attach
        );
        assert!(
            f32::from(attach.right()) <= f32::from(send.left()) + 0.5,
            "attach {:?} overlapped send {:?}",
            attach,
            send
        );
        assert!(
            f32::from(send.right()) <= f32::from(row.right()) + 0.5,
            "send {:?} overflowed row {:?}",
            send,
            row
        );
        // Also assert zero vertical overflow outside the footer row and composer card bounds.
        if let Some(card) = captured.card {
            assert!(
                f32::from(row.bottom()) <= f32::from(card.bottom()) + 0.5,
                "row {:?} overflowed card bottom {:?}",
                row,
                card
            );
            assert!(
                f32::from(context.bottom()) <= f32::from(card.bottom()) + 0.5,
                "context {:?} poked below card bottom {:?}",
                context,
                card
            );
        }
        assert!(
            f32::from(context.bottom()) <= f32::from(row.bottom()) + 0.5,
            "context {:?} overflowed row bottom {:?}",
            context,
            row
        );
        assert!(
            f32::from(send.right()) <= 360.0 + 0.5,
            "send {:?} overflowed 360px viewport",
            send
        );
    }

    #[gpui::test]
    async fn vision_unsupported_model_shows_callout_and_blocks_send(cx: &mut gpui::TestAppContext) {
        use std::io::Cursor;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let mut png_bytes = Cursor::new(Vec::new());
        let img_buf = image::ImageBuffer::from_pixel(4, 4, image::Rgba([20, 120, 220, 255]));
        image::DynamicImage::ImageRgba8(img_buf)
            .write_to(&mut png_bytes, image::ImageFormat::Png)
            .expect("encode png");
        let pending = crate::image_attachments::normalize_image_bytes(
            &png_bytes.into_inner(),
            Some(image::ImageFormat::Png),
            "test.png".into(),
            crate::image_attachments::MAX_IMAGE_EDGE_PX,
            crate::image_attachments::MAX_ENCODED_IMAGE_BYTES,
        )
        .expect("normalize test png");

        let bounds_opt = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(640.0), px(280.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds_opt)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.selected_model_id = Some("deepseek-chat".to_string());
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "deepseek-chat".to_string(),
                                display_name: "deepseek-chat".to_string(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(64_000),
                                reasoning_capability:
                                    skarn_protocol::ReasoningCapabilityDto::default(),
                                supports_vision: false,
                            });
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "gpt-4o".to_string(),
                                display_name: "gpt-4o".to_string(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(128_000),
                                reasoning_capability:
                                    skarn_protocol::ReasoningCapabilityDto::default(),
                                supports_vision: true,
                            });
                        });
                        cx.new(|cx| ComposerView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");

        // Attach image while text-only model is selected.
        let bridge = root.update(&mut vcx, |view, cx| {
            view.add_pending_image(pending, cx);
            view.content = "what is in this screenshot?".into();
            assert!(!view.bridge.read(cx).active_model_supports_vision());
            view.bridge.clone()
        });

        // Rendering succeeds with the inline StudioCallout warning visible.
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(640.0), px(280.0)),
            |_, _| gpui::div(),
        );

        // Attempting to send must NOT clear attachments or prompt while vision is unsupported.
        vcx.update(|window, cx| {
            root.update(cx, |view, cx| view.submit_current_prompt(window, cx));
        });
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.pending_images.len(),
                1,
                "attachment must stay attached when blocked"
            );
            assert!(
                !view.content.is_empty(),
                "draft must stay intact when blocked"
            );
        });

        // Switching to a vision-capable model clears the block.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, _| {
                b.selected_model_id = Some("gpt-4o".to_string());
                assert!(b.active_model_supports_vision());
            });
        });
    }

    #[gpui::test]
    async fn permission_mode_couples_with_workspace_trust_and_updates_runtime(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("demo-ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| ComposerView::new_compact(bridge, cx))
                })
            })
            .await
            .expect("open composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");
        let bridge = root.read_with(&vcx, |v, _| v.bridge.clone());

        // Open untrusted folder -> trust banner shows, Auto & Autopilot are blocked.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_folder_at(ws.to_string_lossy().into_owned(), cx);
                assert!(b.should_show_trust_banner());
                assert!(!b.is_active_workspace_trusted());
                assert!(!b.set_permission_mode(AgentModeDto::Auto, cx));
                assert!(!b.set_permission_mode(AgentModeDto::Autopilot, cx));
                assert_eq!(b.permission_mode, AgentModeDto::Review);
                assert!(b.set_permission_mode(AgentModeDto::ReadOnly, cx));
                assert_eq!(b.permission_mode, AgentModeDto::ReadOnly);
            });
        });

        // Trust workspace -> banner disappears and Auto / Autopilot unlock live.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.trust_active_workspace(cx);
                assert!(!b.should_show_trust_banner());
                assert!(b.is_active_workspace_trusted());
                assert!(b.set_permission_mode(AgentModeDto::Auto, cx));
                assert_eq!(b.runtime().effective_permission_mode(), AgentModeDto::Auto);
                assert!(b.set_permission_mode(AgentModeDto::Autopilot, cx));
                assert_eq!(
                    b.runtime().effective_permission_mode(),
                    AgentModeDto::Autopilot
                );
            });
        });
    }

    #[gpui::test]
    async fn composer_200_char_token_and_30_line_paste_stay_inside_envelope(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(360.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                crate::ui::register_context_menu_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        cx.new(|cx| ComposerView::new_compact(bridge, cx))
                    },
                )
            })
            .await
            .expect("open 360px composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");

        // 1. 200-char unbroken token must stay strictly within 360px card width.
        let long_token = "A".repeat(200);
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.focus(window, cx);
                v.replace_text_in_range(None, &long_token, window, cx);
            });
        });
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let cap1 = root.read_with(&vcx, |v, _| v.last_footer_bounds.borrow().clone());
        let card1 = cap1.card.expect("card bounds");
        let input1 = cap1.input_area.expect("input_area bounds");
        let row1 = cap1.row.expect("footer row bounds");
        assert!(
            f32::from(card1.right()) <= 360.5,
            "200-char token pushed card past 360px: {card1:?}"
        );
        assert!(
            f32::from(input1.right()) <= f32::from(card1.right()) + 0.5,
            "200-char token pushed input past card right: {input1:?} vs {card1:?}"
        );
        assert!(
            f32::from(input1.bottom()) <= f32::from(row1.top()) + 0.5,
            "200-char token overlapped footer row: {input1:?} vs {row1:?}"
        );

        // 2. 30-line multi-paragraph paste must cap at max_h (180px), enable vertical scroll,
        //    auto-scroll to caret, and never clip or overlap footer controls.
        let thirty_lines = (1..=30)
            .map(|i| format!("Paragraph line {i}: log entry with payload=ok"))
            .collect::<Vec<_>>()
            .join("\n");
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.clear_input(window);
                v.replace_text_in_range(None, &thirty_lines, window, cx);
            });
        });
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let cap2 = root.read_with(&vcx, |v, _| v.last_footer_bounds.borrow().clone());
        let card2 = cap2.card.expect("card bounds after 30 lines");
        let input2 = cap2.input_area.expect("input bounds after 30 lines");
        let row2 = cap2.row.expect("footer row bounds after 30 lines");
        let send2 = cap2.send.expect("send bounds after 30 lines");

        assert!(
            f32::from(input2.size.height) >= COMPOSER_MIN_INPUT_HEIGHT_PX - 0.5,
            "input height below min_h: {:?}",
            input2.size.height
        );
        assert!(
            f32::from(input2.size.height) <= COMPOSER_MAX_INPUT_HEIGHT_PX + 0.5,
            "30-line paste exceeded max_h(180): {:?}",
            input2.size.height
        );
        assert!(
            f32::from(input2.bottom()) <= f32::from(row2.top()) + 0.5,
            "30-line paste overlapped footer row: {input2:?} vs {row2:?}"
        );
        assert!(
            f32::from(send2.bottom()) <= f32::from(card2.bottom()) + 0.5,
            "send button clipped below card: {send2:?} vs {card2:?}"
        );
        root.read_with(&vcx, |v, _| {
            assert!(
                f32::from(v.total_content_height) > f32::from(v.last_viewport_height),
                "30 lines must exceed viewport height for vertical scrolling"
            );
            assert!(
                f32::from(v.scroll_y) > 0.0,
                "expected auto-scroll-to-caret after pasting 30 lines, got {:?}",
                v.scroll_y
            );
        });
    }

    #[test]
    fn composer_live_styling_preserves_literal_underscores_and_mentions() {
        let theme = crate::theme::ThemeVariant::BasaltDark.palette();
        let base_font = Font {
            family: FONT_UI.into(),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            ..Default::default()
        };

        // `**bold**`, `*italic*`, `` `code` ``, plus literal underscores & `@src/__test__.rs`.
        let line =
            "Use **bold**, *em*, `code_fn`, snake_case, node_modules, _build, and @src/__test__.rs";
        let runs = build_composer_line_runs(line, 0, 999, None, false, &base_font, theme);

        let mut offset = 0usize;
        let slices: Vec<(&str, &TextRun)> = runs
            .iter()
            .map(|r| {
                let s = &line[offset..offset + r.len];
                offset += r.len;
                (s, r)
            })
            .collect();
        assert_eq!(offset, line.len(), "runs must cover exact byte length");

        let bold_run = slices
            .iter()
            .find(|(s, _)| *s == "bold")
            .expect("bold run")
            .1;
        assert_eq!(bold_run.font.weight, FontWeight::BOLD);

        let italic_run = slices
            .iter()
            .find(|(s, _)| *s == "em")
            .expect("italic run")
            .1;
        assert_eq!(italic_run.font.style, FontStyle::Italic);

        let code_run = slices
            .iter()
            .find(|(s, _)| *s == "code_fn")
            .expect("code run")
            .1;
        assert_eq!(code_run.font.family.as_ref(), FONT_MONO);
        assert_eq!(code_run.font.style, FontStyle::Normal);
        assert!(code_run.background_color.is_some());

        // None of snake_case, node_modules, _build, or @src/__test__.rs may be italicized!
        for literal in ["snake_case", "node_modules", "_build"] {
            let found = slices
                .iter()
                .find(|(s, _)| s.contains(literal))
                .expect("literal segment");
            assert_eq!(
                found.1.font.style,
                FontStyle::Normal,
                "{literal} must never be italic-mangled"
            );
        }
        let mention = slices
            .iter()
            .find(|(s, _)| *s == "@src/__test__.rs")
            .expect("mention run")
            .1;
        assert_eq!(mention.font.style, FontStyle::Normal);
        assert_eq!(mention.font.family.as_ref(), FONT_MONO);
    }

    #[gpui::test]
    async fn composer_smart_paste_auto_fences_large_guard_and_undo(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| ComposerView::new(bridge, cx))
                })
            })
            .await
            .expect("open composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");

        // 1. Multi-line Rust snippet auto-fences cleanly and reverts to raw text via Undo.
        let script = "pub fn greet() {\n    let msg = \"hi\";\n    println!(\"{msg}\");\n}";
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.focus(window, cx);
                v.apply_smart_text_paste(script, false, window, cx);
            });
        });
        root.read_with(&vcx, |v, _| {
            assert!(
                v.content.starts_with("```rust\n"),
                "expected auto-fenced rust block, got {:?}",
                v.content
            );
            assert!(v.content.ends_with("\n```"));
        });
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.undo(&Undo, window, cx);
            });
        });
        root.read_with(&vcx, |v, _| {
            assert_eq!(
                v.content.as_ref(),
                script,
                "Ctrl+Z must revert auto-fenced paste back to raw plain text"
            );
        });

        // 2. > 32 KiB paste attaches as a snippet chip without bloating the prompt box.
        let huge = "log line payload=0123456789abcdef\n".repeat(1200);
        assert!(huge.len() > LARGE_PASTE_MAX_BYTES);
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.clear_input(window);
                v.apply_smart_text_paste(&huge, false, window, cx);
            });
        });
        root.read_with(&vcx, |v, _| {
            assert!(
                v.content.is_empty(),
                "huge paste must not bloat input buffer"
            );
            assert_eq!(v.pending_snippets.len(), 1);
            assert_eq!(v.pending_snippets[0].filename, "pasted-snippet.txt");
            assert!(v.pending_snippets[0].byte_size > LARGE_PASTE_MAX_BYTES);
        });

        // 3. Ctrl+Shift+V (raw_inline=true) pastes the large text directly inline.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.pending_snippets.clear();
                v.apply_smart_text_paste(&huge, true, window, cx);
            });
        });
        root.read_with(&vcx, |v, _| {
            assert!(v.pending_snippets.is_empty());
            assert_eq!(v.content.len(), huge.len());
        });
    }

    #[gpui::test]
    async fn composer_fence_indent_outdent_and_exit_preserve_shift_tab_outside(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| ComposerView::new(bridge, cx))
                })
            })
            .await
            .expect("open composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");

        // Outside a fence: Shift+Tab toggles Build -> Plan.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.focus(window, cx);
                assert_eq!(v.bridge.read(cx).work_mode, ComposerWorkMode::Build);
                v.toggle_work_mode(&ToggleWorkMode, window, cx);
                assert_eq!(v.bridge.read(cx).work_mode, ComposerWorkMode::Plan);
            });
        });

        // Inside a fence: Enter preserves indent, Tab indents, Shift+Tab outdents WITHOUT toggling mode.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                let seed = "```rust\n    let x = 1;";
                v.content = seed.into();
                v.selected_range = seed.len()..seed.len();
                v.insert_newline(&InsertNewline, window, cx);
                assert!(v.content.ends_with("\n    "));

                v.accept_completion(&AcceptCompletion, window, cx);
                assert!(v.content.ends_with("\n      "));

                v.toggle_work_mode(&ToggleWorkMode, window, cx);
                assert!(v.content.ends_with("\n    "));
                assert_eq!(
                    v.bridge.read(cx).work_mode,
                    ComposerWorkMode::Plan,
                    "Shift+Tab inside a fence must NOT toggle work mode"
                );
            });
        });

        // Closing ``` + Enter exits cleanly without carrying indent.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                let seed = "```rust\n    let x = 1;\n```";
                v.content = seed.into();
                v.selected_range = seed.len()..seed.len();
                v.insert_newline(&InsertNewline, window, cx);
                assert!(v.content.ends_with("\n```\n"));
            });
        });
    }

    fn make_hud_test_session(
        sid: &skarn_protocol::SessionId,
        todos: Vec<TodoDto>,
    ) -> skarn_protocol::AgentSessionLiveDto {
        skarn_protocol::AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "HUD Test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: Vec::new(),
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos,
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        }
    }

    fn make_hud_test_todo(id: &str, title: &str, status: TodoStatusDto) -> TodoDto {
        TodoDto {
            id: id.into(),
            title: title.into(),
            status,
            active_form: None,
            updated_at: 1,
        }
    }

    fn assert_bounds_inside_window(b: Bounds<Pixels>, width: f32, height: f32, label: &str) {
        assert!(
            f32::from(b.left()) >= -0.5
                && f32::from(b.top()) >= -0.5
                && f32::from(b.right()) <= width + 0.5
                && f32::from(b.bottom()) <= height + 0.5,
            "{label} {b:?} escaped window ({width}x{height})"
        );
    }

    fn init_dirty_git_workspace(dir: &std::path::Path) {
        std::fs::write(dir.join("README.md"), "line 1\nline 2\n").expect("write readme");
        let repo = git2::Repository::init(dir).expect("git init");
        let sig = git2::Signature::now("Skarn", "skarn@example.com").expect("sig");
        let mut index = repo.index().expect("index");
        index
            .add_path(std::path::Path::new("README.md"))
            .expect("add");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("write tree");
        let tree = repo.find_tree(tree_id).expect("find tree");
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("commit");
        // Modify tracked file so working-tree diff pill has live +A -D stats.
        std::fs::write(dir.join("README.md"), "line 1\nline 2 updated\nline 3\n")
            .expect("modify readme");
    }

    async fn open_hud_test_window(
        cx: &mut gpui::TestAppContext,
        ws_dir: &std::path::Path,
        width: f32,
        height: f32,
        todos: Vec<TodoDto>,
    ) -> (
        gpui::WindowHandle<ComposerView>,
        gpui::VisualTestContext,
        Entity<ComposerView>,
        Entity<RuntimeBridge>,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let settings_path = settings_dir.path().join("settings.json");
        std::mem::forget(settings_dir);
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        let ws_str = ws_dir.to_string_lossy().to_string();
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(width), px(height)),
        };
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.open_folder_at(ws_str.clone(), cx);
                            b.reload_git_repo_entries();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| ComposerView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open hud window");
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        // Drain any async runtime event emitted by `open_folder_at` before seeding test todos,
        // otherwise the pump's `resync_from_runtime()` overwrites `b.snapshot.sessions`.
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                if !todos.is_empty() {
                    let sid = skarn_protocol::SessionId::new("sess_hud").expect("sid");
                    b.snapshot.sessions = vec![make_hud_test_session(&sid, todos)];
                    b.active_session_id = Some(sid);
                }
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let root = window.root(&mut vcx).expect("composer root");
        (window, vcx, root, bridge)
    }

    #[gpui::test]
    async fn workspace_hud_popover_clamps_to_viewport_and_dismisses_on_esc_and_outside_click(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        for (w, h) in [(900.0, 620.0), (1280.0, 800.0)] {
            let (_window, mut vcx, root, bridge) =
                open_hud_test_window(cx, ws.path(), w, h, Vec::new()).await;

            // Live diff stats should populate from git workdir diff.
            let diff_stats = bridge.read_with(&vcx, |b, _| b.git_diff_stats);
            assert!(
                diff_stats.is_dirty(),
                "expected dirty diff stats on git repo"
            );

            let ws_pill = root
                .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_pill)
                .expect("workspace pill bounds");
            let pill_center = ws_pill.center();

            // Click workspace pill -> opens popover.
            vcx.simulate_click(pill_center, gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Workspace)
            );
            let pop = root
                .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_popover)
                .expect("workspace popover bounds");
            assert_bounds_inside_window(pop, w, h, "workspace popover");

            // Esc dismisses popover.
            vcx.simulate_keystrokes("escape");
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);

            // Re-open, then click outside -> dismisses cleanly.
            vcx.simulate_click(pill_center, gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Workspace)
            );
            vcx.simulate_click(point(px(12.0), px(12.0)), gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);
        }
    }

    #[gpui::test]
    async fn task_peek_pill_opens_mini_popover_and_collapses_when_inspector_tasks_open(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let todos = vec![
            make_hud_test_todo("1", "Audit bridge", TodoStatusDto::Completed),
            make_hud_test_todo(
                "2",
                "Implement workspace HUD popover and active task peek",
                TodoStatusDto::InProgress,
            ),
            make_hud_test_todo("3", "Verify gates", TodoStatusDto::Pending),
        ];

        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 900.0, 620.0, todos).await;

        let pill_full = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
            .expect("tasks pill bounds");
        let ws_pill = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_pill)
            .expect("workspace pill bounds");

        // Clicking Task Peek pill opens mini-popover WITHOUT opening Right Inspector.
        vcx.simulate_click(pill_full.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Tasks)
        );
        assert!(
            !bridge.read_with(&vcx, |b, _| b.inspector_open),
            "Task Peek mini-popover must NOT force Right Inspector open"
        );
        let tasks_pop = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_popover)
            .expect("tasks popover bounds");
        assert_bounds_inside_window(tasks_pop, 900.0, 620.0, "tasks popover");

        // Mutual exclusion: clicking Workspace pill closes Tasks popover and opens Workspace popover.
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Workspace)
        );

        // Opening Right Inspector -> Tasks collapses the peek pill to compact count-only width.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_inspector_tab(InspectorTab::Tasks, cx);
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let pill_compact = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
            .expect("compact tasks pill bounds");
        assert!(
            f32::from(pill_compact.size.width) + 20.0 < f32::from(pill_full.size.width),
            "expected compact tasks pill ({:?}) to be strictly narrower than full pill ({:?})",
            pill_compact.size.width,
            pill_full.size.width
        );
    }

    #[gpui::test]
    async fn workspace_hud_changes_row_opens_inspector_changes_and_closes_popover(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 900.0, 620.0, Vec::new()).await;

        let ws_pill = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_pill)
            .expect("workspace pill bounds");
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Workspace)
        );

        let changes_row = vcx
            .debug_bounds("composer-ws-changes-row")
            .expect("Changes row bounds inside Workspace HUD");
        vcx.simulate_click(changes_row.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);
        assert!(bridge.read_with(&vcx, |b, _| b.inspector_open));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.inspector_tab),
            InspectorTab::Changes
        );
    }

    #[gpui::test]
    async fn task_popover_does_not_clip_top_row_under_header_or_overflow_horizontally(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let todos = vec![
            make_hud_test_todo(
                "1",
                "Inspect approval card resurrection lifecycle across runtime bridge and projection",
                TodoStatusDto::Completed,
            ),
            make_hud_test_todo(
                "2",
                "Classify read-only bash commands and compound git inspection chains as low risk",
                TodoStatusDto::Completed,
            ),
            make_hud_test_todo(
                "3",
                "Propagate live permission mode switches immediately into running turns",
                TodoStatusDto::InProgress,
            ),
            make_hud_test_todo(
                "4",
                "Detach transcript from tail follow permanently on upward user scroll",
                TodoStatusDto::Pending,
            ),
            make_hud_test_todo(
                "5",
                "Fix active task mini-popover clipping for multi-line task checklists",
                TodoStatusDto::Pending,
            ),
            make_hud_test_todo(
                "6",
                "Run all release verification gates and report exact root causes",
                TodoStatusDto::Pending,
            ),
        ];

        let (_window, mut vcx, root, _bridge) =
            open_hud_test_window(cx, ws.path(), 900.0, 620.0, todos).await;

        let pill = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
            .expect("tasks pill bounds");
        vcx.simulate_click(pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let (pop, header, first_row) = root.read_with(&vcx, |v, _| {
            let hb = v.last_hud_bounds.borrow();
            (
                hb.tasks_popover.expect("tasks popover bounds"),
                hb.tasks_popover_header.expect("tasks header bounds"),
                hb.tasks_popover_first_row.expect("tasks first row bounds"),
            )
        });
        assert_bounds_inside_window(pop, 900.0, 620.0, "tasks popover");
        assert!(
            first_row.top() >= header.bottom(),
            "first task row ({:?}) must start below header bottom ({:?}) with zero top clipping",
            first_row.top(),
            header.bottom()
        );
        assert!(
            first_row.left() >= pop.left() && first_row.right() <= pop.right(),
            "first task row ({first_row:?}) must have zero horizontal overflow inside popover ({pop:?})"
        );
    }

    #[gpui::test]
    async fn recent_projects_deduplicate_windows_case_and_omit_untrusted_badges(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
        bridge.update(cx, |b, _| {
            #[cfg(windows)]
            {
                b.recent_workspaces = vec![
                    "E:/Projects/Skarn".to_string(),
                    r"e:\projects\skarn".to_string(),
                    r"\\?\E:\Projects\Skarn\".to_string(),
                    "E:/Projects/Other".to_string(),
                ];
                let entries = b.recent_workspace_entries();
                assert_eq!(
                    entries.len(),
                    2,
                    "Windows case/slash/verbatim variants must collapse to 1 entry: {entries:?}"
                );
                assert_eq!(entries[0].name, "Skarn");
                assert_eq!(entries[1].name, "Other");
            }
            #[cfg(not(windows))]
            {
                b.recent_workspaces = vec![
                    "/home/dev/Skarn".to_string(),
                    "/home/dev//Skarn/".to_string(),
                    "/home/dev/skarn".to_string(),
                    "/home/dev/Other".to_string(),
                ];
                let entries = b.recent_workspace_entries();
                assert_eq!(
                    entries.len(),
                    3,
                    "POSIX paths must collapse redundant slashes while preserving case sensitivity: {entries:?}"
                );
                assert_eq!(entries[0].name, "Skarn");
                assert_eq!(entries[1].name, "skarn");
                assert_eq!(entries[2].name, "Other");
            }

            // Context meter must never render `0 / 0k` or `0%` when empty or limit unknown.
            let unknown_metrics = crate::runtime_bridge::compute_context_metrics(None, None, false);
            assert_eq!(unknown_metrics.header_summary, "—");
            assert!(!unknown_metrics.header_summary.contains("0 / 0k"));
        });

        // Verify model grouping and suffix preservation helpers.
        assert_eq!(
            model_provider_group("moonshotai/kimi-k3.1-pro", "moonshotai/kimi-k3.1-pro"),
            "Moonshot"
        );
        assert_eq!(
            model_display_name_in_group("moonshotai/kimi-k3.1-pro", "moonshotai/kimi-k3.1-pro"),
            "kimi-k3.1-pro"
        );
        assert_eq!(
            model_display_name_in_group("openai/gpt-5.4-mini", "openai/gpt-5.4-mini"),
            "gpt-5.4-mini"
        );

        // Verify workspace switcher sources render zero loud Untrusted pill badges.
        for src in [
            include_str!("mod.rs"),
            include_str!("workspace_hud/isolation_section.rs"),
            include_str!("../sidebar/workspace_switcher.rs"),
            include_str!("../explorer_pane/render.rs"),
        ] {
            let code_only = src.split("#[cfg(test)]").next().unwrap_or(src);
            assert!(
                !code_only.contains("\"Untrusted\"")
                    && !code_only.contains("Untrusted — Trust")
                    && !code_only.contains("composer-ws-trust-toggle")
                    && !code_only.contains("composer-ws-recent-trust")
                    && !code_only.contains("sidebar-ws-trust-toggle")
                    && !code_only.contains("sidebar-ws-recent-trust")
                    && !code_only.contains("explorer-recent-trust"),
                "workspace dropdown still contains Untrusted badge markup"
            );
        }
    }

    #[gpui::test]
    async fn docked_editor_composer_zero_horizontal_overflow_at_380px(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let bounds_opt = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(380.0), px(260.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds_opt)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.selected_model_id =
                                Some("moonshotai/kimi-k3.1-pro-thinking-preview".to_string());
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "moonshotai/kimi-k3.1-pro-thinking-preview".to_string(),
                                display_name: "moonshotai/kimi-k3.1-pro-thinking-preview"
                                    .to_string(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(128_000),
                                reasoning_capability: skarn_protocol::ReasoningCapabilityDto {
                                    kind: ReasoningKindDto::Levels,
                                    supported_levels: vec![
                                        "low".into(),
                                        "medium".into(),
                                        "high".into(),
                                    ],
                                    default_level: Some("medium".into()),
                                    mandatory: false,
                                    supports_custom_passthrough: false,
                                },
                                supports_vision: false,
                            });
                        });
                        cx.new(|cx| ComposerView::new_compact(bridge, cx))
                    },
                )
            })
            .await
            .expect("open 380px composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(380.0), px(260.0)),
            |_, _| gpui::div(),
        );
        let root = window.root(&mut vcx).expect("composer root");
        let cap = root.read_with(&vcx, |view, _| view.last_footer_bounds.borrow().clone());

        let card = cap.card.expect("card bounds");
        let perm = cap.permission_mode.expect("permission mode bounds");
        let model = cap.model.expect("model bounds");
        let context = cap.context.expect("context bounds");
        let attach = cap.attach.expect("attach bounds");
        let send = cap.send.expect("send bounds");

        for (name, b) in [
            ("permission", perm),
            ("model", model),
            ("context", context),
            ("attach", attach),
            ("send", send),
        ] {
            assert!(
                f32::from(b.left()) >= f32::from(card.left()) - 0.5
                    && f32::from(b.right()) <= f32::from(card.right()) + 0.5
                    && f32::from(b.right()) <= 380.0 + 0.5,
                "{name} {b:?} overflowed 380px docked composer card {card:?}"
            );
        }
        assert!(
            f32::from(model.right()) <= f32::from(context.left()) + 0.5
                || f32::from(model.bottom()) <= f32::from(context.top()) + 0.5,
            "model {model:?} overlapped context {context:?}"
        );
        assert!(
            f32::from(attach.right()) <= f32::from(send.left()) + 0.5,
            "attach {attach:?} overlapped send {send:?}"
        );
    }

    fn init_branched_git_repo(dir: &std::path::Path) {
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main").expect("initial_head");
        let raw = git2::Repository::init_opts(dir, &init_opts).expect("git init");
        let mut cfg = raw.config().expect("cfg");
        cfg.set_str("user.name", "Skarn Test").expect("name");
        cfg.set_str("user.email", "test@example.com")
            .expect("email");
        std::fs::write(dir.join("README.md"), "hello\n").expect("write");
        let repo = skarn_git::GitRepo::open(dir).expect("open");
        repo.stage(&dir.join("README.md")).expect("stage");
        repo.commit("init").expect("commit");
        repo.create_branch("feature-x", None)
            .expect("create feature-x");
        repo.switch_branch("feature-x").expect("switch feature-x");
    }

    #[gpui::test]
    async fn composer_recovery_bar_precedence_and_untrusted_workspace_action(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_branched_git_repo(ws.path());

        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;

        // Create a real durable session inside runtime, set expected branch to "main" while HEAD is "feature-x".
        let sid = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.new_session(cx);
                let sid = b.active_session_id.clone().expect("active session");
                let _ = b
                    .runtime()
                    .dispatch_result(skarn_protocol::RequestEnvelope {
                        protocol_version: skarn_protocol::PROTOCOL_VERSION,
                        workspace_id: Some(b.bootstrap.workspace.id.clone()),
                        core_instance_id: Some(b.runtime().core_instance_id()),
                        request_id: skarn_protocol::RequestId::new("req_set_exp").expect("req"),
                        session_id: Some(sid.clone()),
                        payload: skarn_protocol::FrontendCommand::SetSessionExpectedBranch {
                            session_id: sid.clone(),
                            branch_name: Some("main".to_string()),
                        },
                    });
                b.resync_from_runtime();
                b.reload_git_repo_entries();
                // Trigger workspace_untrusted by attempting a mutating permission mode on an untrusted repo.
                assert!(!b.is_active_workspace_trusted());
                assert!(!b.set_permission_mode(AgentModeDto::Auto, cx));
                sid
            })
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // WorkspaceUntrusted must outrank BranchDrifted.
        assert!(matches!(
            bridge.read_with(&vcx, |b, _| b.active_recovery_state()),
            Some(crate::runtime_bridge::ComposerRecoveryState::WorkspaceUntrusted { .. })
        ));
        assert!(vcx.debug_bounds("composer-recovery-bar").is_some());
        let trust_btn = vcx
            .debug_bounds("composer-recovery-trust-workspace")
            .expect("trust workspace button");
        assert!(
            vcx.debug_bounds("composer-recovery-workspace-settings")
                .is_some(),
            "workspace settings action must render"
        );
        assert!(
            vcx.debug_bounds("composer-recovery-restore-branch")
                .is_none(),
            "branch drift must be hidden while higher-priority trust bar is active"
        );

        // Clicking [Trust workspace] trusts immediately and lets BranchDrifted surface.
        vcx.simulate_click(trust_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| b.is_active_workspace_trusted()));
        assert!(matches!(
            bridge.read_with(&vcx, |b, _| b.active_recovery_state()),
            Some(crate::runtime_bridge::ComposerRecoveryState::BranchDrifted {
                ref expected,
                ref current,
                ..
            }) if expected == "main" && current == "feature-x"
        ));
        let restore_btn = vcx
            .debug_bounds("composer-recovery-restore-branch")
            .expect("restore branch button");
        let keep_btn = vcx
            .debug_bounds("composer-recovery-keep-branch")
            .expect("keep current button");
        assert_bounds_inside_window(restore_btn, 960.0, 640.0, "restore branch btn");
        assert_bounds_inside_window(keep_btn, 960.0, 640.0, "keep current btn");

        // Clicking [Restore branch] switches HEAD safely back to `main` and clears bar.
        vcx.simulate_click(restore_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let repo = skarn_git::GitRepo::open(ws.path()).expect("open repo");
        assert_eq!(repo.current_branch().as_deref(), Some("main"));
        assert!(bridge.read_with(&vcx, |b, _| b.active_recovery_state().is_none()));
        assert!(vcx.debug_bounds("composer-recovery-bar").is_none());

        // Now switch HEAD to `feature-x` again and click [Keep current].
        repo.switch_branch("feature-x").expect("switch feature-x");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.refresh_git(cx));
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let keep_btn_2 = vcx
            .debug_bounds("composer-recovery-keep-branch")
            .expect("keep branch btn after drift");
        vcx.simulate_click(keep_btn_2.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b
                .snapshot
                .sessions
                .iter()
                .find(|s| s.session_id == sid)
                .and_then(|s| s.branch_name.clone())),
            Some("feature-x".to_string())
        );
        assert!(vcx.debug_bounds("composer-recovery-bar").is_none());
    }

    #[gpui::test]
    async fn composer_recovery_bar_handles_missing_folder_and_provider_error(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let missing_dir = ws.path().join("does-not-exist-folder");
        let missing_str = missing_dir.to_string_lossy().to_string();

        for (w, h) in [(380.0, 560.0), (960.0, 640.0)] {
            let (_window, mut vcx, root, bridge) =
                open_hud_test_window(cx, ws.path(), w, h, Vec::new()).await;

            // FolderMissing wins over TurnFailed and fits inside both 380px and 960px.
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let sid = skarn_protocol::SessionId::new("sess_missing").expect("sid");
                    let mut sess = make_hud_test_session(&sid, Vec::new());
                    sess.project_path = Some(missing_str.clone());
                    sess.last_error = Some(skarn_protocol::ProtocolErrorDto {
                        code: "rate_limit".into(),
                        message: "Rate limit reached on active model".into(),
                        retryable: true,
                        ..Default::default()
                    });
                    b.snapshot.sessions = vec![sess];
                    b.active_session_id = Some(sid);
                    cx.notify();
                });
            });
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });

            let bar = vcx
                .debug_bounds("composer-recovery-bar")
                .expect("missing folder recovery bar");
            let choose = vcx
                .debug_bounds("composer-recovery-choose-folder")
                .expect("choose folder button");
            let archive = vcx
                .debug_bounds("composer-recovery-archive-session")
                .expect("archive button");
            assert_bounds_inside_window(bar, w, h, "FolderMissing bar");
            assert_bounds_inside_window(choose, w, h, "Choose folder button");
            assert_bounds_inside_window(archive, w, h, "Archive button");

            // Switch to TurnFailed on existing folder.
            let valid_root = ws.path().to_string_lossy().to_string();
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let sid = skarn_protocol::SessionId::new("sess_err").expect("sid");
                    let mut sess = make_hud_test_session(&sid, Vec::new());
                    sess.project_path = Some(valid_root.clone());
                    sess.last_error = Some(skarn_protocol::ProtocolErrorDto {
                        code: "rate_limit".into(),
                        message: "Rate limit reached on active model".into(),
                        retryable: true,
                        ..Default::default()
                    });
                    b.snapshot.sessions = vec![sess];
                    b.active_session_id = Some(sid);
                    cx.notify();
                });
            });
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });

            let err_bar = vcx
                .debug_bounds("composer-recovery-bar")
                .expect("provider error recovery bar");
            let retry_btn = vcx
                .debug_bounds("composer-recovery-retry")
                .expect("retry button");
            let switch_btn = vcx
                .debug_bounds("composer-recovery-switch-model")
                .expect("switch model button");
            assert_bounds_inside_window(err_bar, w, h, "TurnFailed bar");
            assert_bounds_inside_window(retry_btn, w, h, "Retry button");
            assert_bounds_inside_window(switch_btn, w, h, "Switch model button");

            // [Switch model] opens composer-model-popover.
            vcx.simulate_click(switch_btn.center(), gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Model)
            );
            assert!(vcx.debug_bounds("composer-model-popover").is_some());
        }
    }

    #[gpui::test]
    async fn composer_context_popover_opens_occluded_with_honest_breakdown(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;

        // Verify honest idle and active context metrics (never `0 / 0k` or `0% · 0`).
        let idle_usage = skarn_protocol::ContextWindowUsageDto {
            used_tokens: 0,
            context_window: 128_000,
            compaction_threshold_ratio: 0.85,
            system_and_tools_tokens: 2_250,
            system_and_rules_tokens: 450,
            tools_tokens: 1_800,
            messages_tokens: 0,
            attachments_tokens: 0,
            is_estimated: true,
        };
        let idle_metrics =
            crate::runtime_bridge::compute_context_metrics(Some(&idle_usage), Some(128_000), false);
        assert_eq!(
            idle_metrics.header_summary,
            "No tokens used yet · 128k window"
        );
        assert!(!idle_metrics.header_summary.contains("0 / 0k"));
        assert!(!idle_metrics.header_summary.contains("0%"));
        assert_eq!(idle_metrics.system_and_rules_tokens, 450);
        assert_eq!(idle_metrics.tools_tokens, 1_800);

        let mut sess = make_hud_test_session(
            &skarn_protocol::SessionId::new("sess_ctx").expect("sid"),
            Vec::new(),
        );
        sess.context_usage = Some(idle_usage);
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sess.session_id.clone());
                b.snapshot.sessions = vec![sess];
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let trigger = vcx
            .debug_bounds("composer-context-trigger")
            .expect("context trigger bounds");
        vcx.simulate_click(trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Context)
        );
        let popover = vcx
            .debug_bounds("composer-context-popover")
            .expect("context popover bounds");
        assert_bounds_inside_window(popover, 960.0, 640.0, "context popover");

        // Escape closes popover cleanly.
        vcx.simulate_keystrokes("escape");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);

        // Re-open, then click outside -> closes cleanly.
        vcx.simulate_click(trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Context)
        );
        vcx.simulate_click(point(px(12.0), px(12.0)), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);

        // Verify popover uses StudioPopover / occlude / scroll stop_propagation.
        let src = include_str!("context_indicator.rs")
            .split("mod tests {")
            .next()
            .unwrap_or("");
        assert!(src.contains("StudioPopover::render("));
        assert!(src.contains("\"composer-context-popover\""));
        assert!(src.contains(".occlude()"));
        assert!(src.contains(".on_scroll(|_, _, cx| cx.stop_propagation())"));
    }

    #[test]
    fn canonical_permission_labels_and_effort_bar_scoping() {
        assert_eq!(
            canonical_permission_label(AgentModeDto::ReadOnly),
            "Read-only"
        );
        assert_eq!(canonical_permission_label(AgentModeDto::Review), "Review");
        assert_eq!(canonical_permission_label(AgentModeDto::Auto), "Auto");
        assert_eq!(
            canonical_permission_label(AgentModeDto::Autopilot),
            "Autopilot"
        );
        for (_, _, label, desc) in PERMISSION_MODE_OPTIONS {
            assert!(!label.contains('\u{26a1}'), "no lightning emoji in {label}");
            assert!(!desc.contains('\u{26a1}'), "no lightning emoji in {desc}");
            assert!(label.is_ascii(), "expected crisp ASCII label: {label}");
            assert!(desc.is_ascii(), "expected crisp ASCII subtitle: {desc}");
        }

        let native = skarn_protocol::PlaneId::native_skarn();
        let claude = skarn_protocol::PlaneId::claude_agent_cli();
        assert!(effort_bar_targets_active(
            &ModelFlyoutTarget::Plane(claude.clone()),
            &claude,
            "openai",
        ));
        assert!(!effort_bar_targets_active(
            &ModelFlyoutTarget::Plane(native.clone()),
            &claude,
            "openai",
        ));
        assert!(effort_bar_targets_active(
            &ModelFlyoutTarget::Provider("OpenAI".into()),
            &native,
            "openai",
        ));
        assert!(!effort_bar_targets_active(
            &ModelFlyoutTarget::Provider("anthropic".into()),
            &native,
            "openai",
        ));
        assert!(!effort_bar_targets_active(
            &ModelFlyoutTarget::Provider("openai".into()),
            &claude,
            "openai",
        ));
    }

    #[gpui::test]
    async fn reply_to_response_populates_pill_dismisses_and_formats_quoted_prompt(
        cx: &mut gpui::TestAppContext,
    ) {
        struct ReplyTestShell {
            transcript: Entity<crate::transcript::TranscriptView>,
            composer: Entity<ComposerView>,
        }
        impl Render for ReplyTestShell {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(self.transcript.clone()),
                    )
                    .child(self.composer.clone())
            }
        }

        // UTF-8 safe excerpt and bounded quote block helpers.
        let long_utf8 = format!("Café — {}", "token_é🌍 ".repeat(200));
        let excerpt = crate::runtime_bridge::make_reply_excerpt(&long_utf8);
        assert!(excerpt.ends_with('…'));
        assert!(excerpt.chars().count() <= crate::runtime_bridge::REPLY_EXCERPT_MAX_CHARS);
        assert!(!excerpt.contains('\n'));
        let quoted = format_reply_quote_block(&long_utf8);
        assert!(quoted.starts_with("> Replying to previous response:\n> "));
        assert!(quoted.ends_with('…'));

        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let sid_1 = skarn_protocol::SessionId::new("sess_reply_1").expect("sid_1");
        let sid_2 = skarn_protocol::SessionId::new("sess_reply_2").expect("sid_2");
        let turn_id = skarn_protocol::TurnId::new("t_reply_1").expect("turn_id");
        let msg_id = skarn_protocol::MessageId::new("m_reply_asst").expect("msg_id");
        let req_id = skarn_protocol::RequestId::new("req_reply_1").expect("req_id");
        let response_text = "First line with café\n\nSecond line explaining `composer.rs` — 🌍";

        let session_1 = skarn_protocol::AgentSessionLiveDto {
            session_id: sid_1.clone(),
            title: "Reply session 1".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                skarn_protocol::MessageDto {
                    message_id: skarn_protocol::MessageId::new("m_reply_user").expect("m_user"),
                    session_id: sid_1.clone(),
                    role: skarn_protocol::MessageRole::User,
                    text: "Explain composer reply flow".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                skarn_protocol::MessageDto {
                    message_id: msg_id.clone(),
                    session_id: sid_1.clone(),
                    role: skarn_protocol::MessageRole::Assistant,
                    text: response_text.into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![skarn_protocol::AgentTimelineEntryDto {
                sequence: 1,
                event: skarn_protocol::AgentTimelineEventDto::ChatCompleted(
                    skarn_protocol::ChatCompletedDto {
                        request_id: req_id,
                        session_id: sid_1.clone(),
                        turn_id: turn_id.clone(),
                        message_id: msg_id,
                        model_id: Some("test/model".into()),
                        text: response_text.into(),
                        total_tokens: 0,
                        cost_usd: 0.0,
                    },
                ),
            }],
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        };
        let session_2 = skarn_protocol::AgentSessionLiveDto {
            session_id: sid_2.clone(),
            title: "Reply session 2".into(),
            messages: Vec::new(),
            timeline: Vec::new(),
            ..session_1.clone()
        };
        let session_1_for_submit = session_1.clone();

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let composer_cell_clone = composer_cell.clone();
        let sid_open = sid_1.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session_1, session_2];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        let transcript =
                            cx.new(|cx| crate::transcript::TranscriptView::new(bridge.clone(), cx));
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bridge_cell_clone.borrow_mut() = Some(bridge);
                        *composer_cell_clone.borrow_mut() = Some(composer.clone());
                        cx.new(|_| ReplyTestShell {
                            transcript,
                            composer,
                        })
                    },
                )
            })
            .await
            .expect("open reply test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let composer = composer_cell.borrow().clone().expect("composer");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // 1. Clicking Reply populates ComposerReplyTarget, shows pill, and focuses composer.
        let reply_btn = vcx
            .debug_bounds("transcript-action-reply")
            .expect("reply button bounds");
        vcx.simulate_click(reply_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        let target = bridge
            .read_with(&vcx, |b, _| b.active_reply_target().cloned())
            .expect("reply target set");
        assert_eq!(target.turn_id, "t_reply_1");
        assert_eq!(target.full_text, response_text);
        assert!(!target.excerpt.contains('\n'));
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
        assert!(vcx.update(|window, cx| composer.read(cx).focus_handle.is_focused(window)));

        // 2. Clicking × dismisses the pill cleanly.
        let dismiss_btn = vcx
            .debug_bounds("composer-reply-dismiss")
            .expect("dismiss button bounds");
        vcx.simulate_click(dismiss_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.active_reply_target().is_none()));
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());

        // 3. Pressing Escape in composer dismisses the pill when no popover is open.
        let reply_btn = vcx
            .debug_bounds("transcript-action-reply")
            .expect("reply button bounds");
        vcx.simulate_click(reply_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
        vcx.simulate_keystrokes("escape");
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.active_reply_target().is_none()));
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());

        // 4. Switching sessions clears the reply pill automatically.
        let reply_btn = vcx
            .debug_bounds("transcript-action-reply")
            .expect("reply button bounds");
        vcx.simulate_click(reply_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.switch_session(sid_2.clone(), cx));
        });
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.reply_target.is_none()));
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());

        // 5. Submitting a reply prepends the quoted Markdown reference block and clears the pill.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.snapshot.sessions = vec![session_1_for_submit];
                b.active_session_id = Some(sid_1.clone());
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                b.set_reply_target("t_reply_1".into(), response_text.into(), cx);
            });
        });
        draw(&mut vcx);
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
        vcx.update(|window, cx| {
            composer.update(cx, |c, cx| {
                c.focus(window, cx);
                c.content = "Can you expand on line two?".into();
                c.submit_current_prompt(window, cx);
            });
        });
        vcx.run_until_parked();
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.active_reply_target().is_none()));
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());
        let dispatched = bridge.read_with(&vcx, |b, _| b.dispatched_prompts.clone());
        assert_eq!(dispatched.len(), 1);
        assert_eq!(
            dispatched[0],
            "> Replying to previous response:\n> First line with café\n>\n> Second line explaining `composer.rs` — 🌍\n\nCan you expand on line two?"
        );
    }

    #[test]
    fn plane_picker_rules_preserve_claude_agent_label_and_block_unavailable_or_busy() {
        let native = PlaneDescriptor::native_skarn();
        assert_eq!(plane_display_label(&native), "Skarn Native");
        assert_eq!(
            plane_capability_pills(native.capabilities),
            vec!["Checkpoints", "Approvals", "Worktrees"]
        );
        assert_eq!(plane_switch_block_reason(&native, true, false), None);
        assert_eq!(plane_switch_block_reason(&native, true, true), None);

        let claude = PlaneDescriptor {
            id: skarn_protocol::PlaneId::claude_agent_cli(),
            kind: PlaneKind::ClaudeAgentCli,
            display_name: "Claude Agent".to_string(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: false,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available: true,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(plane_display_label(&claude), "Claude Agent");
        assert_eq!(
            plane_capability_pills(claude.capabilities),
            vec!["Worktrees"]
        );
        assert_eq!(plane_switch_block_reason(&claude, false, false), None);
        assert_eq!(
            plane_switch_block_reason(&claude, false, true),
            Some("Wait for turn to finish")
        );

        let claude_missing = PlaneDescriptor {
            available: false,
            ..claude
        };
        let missing_hint = plane_switch_block_reason(&claude_missing, false, false)
            .expect("unavailable plane must be blocked");
        assert_eq!(missing_hint, "Not installed");

        let codex_missing = PlaneDescriptor {
            id: skarn_protocol::PlaneId::codex_app_server(),
            kind: PlaneKind::CodexAppServer,
            display_name: "Codex".to_string(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: true,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available: false,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(
            plane_switch_block_reason(&codex_missing, false, false),
            Some("Not installed")
        );

        let agy_missing = PlaneDescriptor {
            id: skarn_protocol::PlaneId::antigravity_acp(),
            kind: PlaneKind::AntigravityAcp,
            display_name: "Antigravity".to_string(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: true,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available: false,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(
            plane_switch_block_reason(&agy_missing, false, false),
            Some("Not installed")
        );

        assert_eq!(
            format_workspace_hud_pill_label("Claude Agent", true, Some("skarn/a1b2"), Some("main")),
            "Claude Agent · skarn/a1b2"
        );
        assert_eq!(
            format_workspace_hud_pill_label("Skarn Native", false, None, None),
            "Skarn Native"
        );
    }

    #[test]
    fn worktree_cleanup_transitions_to_inline_confirm_on_dirty_worktree_and_clears_otherwise() {
        let sid = SessionId::new("sess_wt_confirm").expect("sid");
        let dirty_err = Err(skarn_protocol::ProtocolErrorDto::new(
            "dirty_worktree",
            "Worktree has uncommitted changes.",
            false,
        ));
        assert_eq!(
            next_worktree_cleanup_state_after_result(&sid, &dirty_err),
            WorktreeCleanupState::ConfirmDirty {
                session_id: sid.clone()
            }
        );

        let other_err = Err(skarn_protocol::ProtocolErrorDto::new(
            "git_failed",
            "Failed to remove worktree.",
            false,
        ));
        assert_eq!(
            next_worktree_cleanup_state_after_result(&sid, &other_err),
            WorktreeCleanupState::Idle
        );

        let ok: Result<(), skarn_protocol::ProtocolErrorDto> = Ok(());
        assert_eq!(
            next_worktree_cleanup_state_after_result(&sid, &ok),
            WorktreeCleanupState::Idle
        );
    }

    #[test]
    fn task_peak_visibility_and_animation_invariants_guarantee_zero_idle() {
        assert!(!should_show_task_peak_pill(false, false));
        assert!(should_show_task_peak_pill(false, true));
        assert!(should_show_task_peak_pill(true, false));
        assert!(should_show_task_peak_pill(true, true));

        // Animation strictly false whenever settled or reduced motion is enabled.
        assert!(!should_animate_task_peak(false, false, false, false));
        assert!(!should_animate_task_peak(true, true, false, false));
        assert!(!should_animate_task_peak(true, false, false, false));
        assert!(!should_animate_task_peak(true, true, true, true));
        assert!(should_animate_task_peak(false, false, true, false));
        assert!(should_animate_task_peak(true, true, true, false));
        assert!(!should_animate_task_peak(true, false, true, false));

        let completed = summarize_todos(&[
            make_hud_test_todo("1", "Wire HUD", TodoStatusDto::Completed),
            make_hud_test_todo("2", "Verify gates", TodoStatusDto::Completed),
        ]);
        assert_eq!(
            format_task_peak_count_label(&completed, false),
            "Completed · 2/2"
        );
    }

    #[gpui::test]
    async fn popovers_are_mutually_exclusive_dismiss_on_esc_and_settle_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let todos = vec![
            make_hud_test_todo("1", "Audit seams", TodoStatusDto::Completed),
            make_hud_test_todo("2", "Wire popovers", TodoStatusDto::InProgress),
        ];
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, todos).await;

        // Open Workspace HUD -> switch to Tasks -> switch to PermissionMode -> Model -> Reasoning -> Context.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
                assert_eq!(v.active_popover, Some(ActivePopover::Workspace));

                // Seed dirty confirmation state, then confirm switching popovers clears it.
                let sid = SessionId::new("sess_dirty").expect("sid");
                v.worktree_cleanup_state = WorktreeCleanupState::ConfirmDirty { session_id: sid };

                v.set_active_popover(Some(ActivePopover::Tasks), true);
                assert_eq!(v.active_popover, Some(ActivePopover::Tasks));
                assert_eq!(v.worktree_cleanup_state, WorktreeCleanupState::Idle);

                v.set_active_popover(Some(ActivePopover::PermissionMode), true);
                assert_eq!(v.active_popover, Some(ActivePopover::PermissionMode));

                v.set_active_popover(Some(ActivePopover::Model), true);
                assert_eq!(v.active_popover, Some(ActivePopover::Model));

                v.set_active_popover(Some(ActivePopover::Context), true);
                assert_eq!(v.active_popover, Some(ActivePopover::Context));

                // Escape dismisses cleanly.
                v.cancel_turn(&CancelTurn, window, cx);
                assert_eq!(v.active_popover, None);
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        // Verify strict 0 idle GPU animations once settled.
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "composer must report 0 active animations when popovers are closed and idle"
        );
    }

    #[gpui::test]
    async fn task_peak_pill_is_absent_when_idle_with_no_tasks(cx: &mut gpui::TestAppContext) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        let (_window, vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        assert!(
            root.read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
                .is_none(),
            "Active Task Peak pill must be absent when idle with no tasks"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[test]
    fn usage_progressive_disclosure_and_row_formatting_match_spec() {
        let make_snap =
            |windows: Vec<UsageWindowDto>, status: PlaneUsageStatus| PlaneUsageSnapshotDto {
                plane_id: skarn_protocol::PlaneId::codex_app_server(),
                status,
                groups: if windows.is_empty() {
                    Vec::new()
                } else {
                    vec![skarn_protocol::UsageGroupDto {
                        name: None,
                        windows,
                    }]
                },
                credits_label: None,
                plan_label: None,
                updated_at_epoch_secs: None,
                note: None,
            };

        // > 20% remaining stays hidden on pill.
        let healthy = make_snap(
            vec![
                UsageWindowDto::new(UsageWindowKind::FiveHour, "5h", 82.0, Some(67_200), None),
                UsageWindowDto::new(UsageWindowKind::Weekly, "7d", 91.0, Some(32_400), None),
            ],
            PlaneUsageStatus::Available,
        );
        assert_eq!(usage_pill_low_quota_token(&healthy), None);
        assert_eq!(
            format_usage_window_row(&healthy.groups[0].windows[0], 52_080),
            "5h · 82% left · resets in 4h 12m"
        );
        assert_eq!(
            format_usage_window_row(&healthy.groups[0].windows[1], 0),
            "7d · 91% left · resets in 9h"
        );

        // Exactly 20% and below surfaces quiet warning token on pill.
        let at_threshold = make_snap(
            vec![UsageWindowDto::new(
                UsageWindowKind::FiveHour,
                "5h",
                20.0,
                None,
                None,
            )],
            PlaneUsageStatus::Available,
        );
        assert_eq!(
            usage_pill_low_quota_token(&at_threshold),
            Some(("5h 20%".to_owned(), false))
        );

        let low = make_snap(
            vec![
                UsageWindowDto::new(UsageWindowKind::FiveHour, "5h", 14.0, Some(67_200), None),
                UsageWindowDto::new(UsageWindowKind::Weekly, "7d", 80.0, Some(32_400), None),
            ],
            PlaneUsageStatus::Available,
        );
        assert_eq!(
            usage_pill_low_quota_token(&low),
            Some(("5h 14%".to_owned(), false))
        );

        // 0% shows Limit reached both on pill and inside row.
        let exhausted = make_snap(
            vec![UsageWindowDto::new(
                UsageWindowKind::FiveHour,
                "5h",
                0.0,
                Some(67_200),
                None,
            )],
            PlaneUsageStatus::Available,
        );
        assert_eq!(
            usage_pill_low_quota_token(&exhausted),
            Some(("Limit reached".to_owned(), true))
        );
        assert_eq!(
            format_usage_window_row(&exhausted.groups[0].windows[0], 67_180),
            "5h · Limit reached · resets soon"
        );

        // Unsupported / unavailable never fabricate a pill indicator.
        let unsupported = PlaneUsageSnapshotDto::unsupported(
            skarn_protocol::PlaneId::native_skarn(),
            "API key / external quota",
        );
        assert_eq!(usage_pill_low_quota_token(&unsupported), None);
        assert_eq!(
            usage_fallback_message(&unsupported),
            "Managed by provider API key"
        );
    }

    #[test]
    fn format_reset_in_formats_relative_countdown_boundaries() {
        let base = 1_790_000_000_i64;
        // Days + hours, exact day boundary, and omitted 0h remainder.
        assert_eq!(
            format_reset_in(base + 2 * 86_400 + 5 * 3_600 + 12 * 60, base),
            "resets in 2d 5h"
        );
        assert_eq!(format_reset_in(base + 2 * 86_400, base), "resets in 2d");
        assert_eq!(
            format_reset_in(base + 2 * 86_400 + 59 * 60, base),
            "resets in 2d"
        );
        // Hours + minutes, exact hour boundary, and omitted 0m remainder.
        assert_eq!(
            format_reset_in(base + 4 * 3_600 + 17 * 60, base),
            "resets in 4h 17m"
        );
        assert_eq!(format_reset_in(base + 4 * 3_600, base), "resets in 4h");
        assert_eq!(format_reset_in(base + 3_600 + 59, base), "resets in 1h");
        // Minutes-only.
        assert_eq!(format_reset_in(base + 59 * 60 + 59, base), "resets in 59m");
        assert_eq!(format_reset_in(base + 42 * 60, base), "resets in 42m");
        assert_eq!(format_reset_in(base + 60, base), "resets in 1m");
        // < 1m, 0s, negative elapsed, and extreme overflow bounds.
        assert_eq!(format_reset_in(base + 59, base), "resets soon");
        assert_eq!(format_reset_in(base + 1, base), "resets soon");
        assert_eq!(format_reset_in(base, base), "resets soon");
        assert_eq!(format_reset_in(base - 1, base), "resets soon");
        assert_eq!(format_reset_in(base - 86_400, base), "resets soon");
        assert_eq!(format_reset_in(i64::MIN, i64::MAX), "resets soon");
    }

    #[gpui::test]
    async fn workspace_plane_pill_uses_active_plane_brand_icon_not_folder(
        cx: &mut gpui::TestAppContext,
    ) {
        let make_plane = |id, kind, display_name: &str| PlaneDescriptor {
            id,
            kind,
            display_name: display_name.to_owned(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: true,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available: true,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        let cases = [
            (
                make_plane(
                    skarn_protocol::PlaneId::antigravity_acp(),
                    PlaneKind::AntigravityAcp,
                    "Antigravity",
                ),
                BrandId::Antigravity,
            ),
            (
                make_plane(
                    skarn_protocol::PlaneId::native_skarn(),
                    PlaneKind::NativeSkarn,
                    "Skarn Native",
                ),
                BrandId::Skarn,
            ),
            (
                make_plane(
                    skarn_protocol::PlaneId::claude_agent_cli(),
                    PlaneKind::ClaudeAgentCli,
                    "Claude Agent",
                ),
                BrandId::Claude,
            ),
            (
                make_plane(
                    skarn_protocol::PlaneId::codex_app_server(),
                    PlaneKind::CodexAppServer,
                    "Codex",
                ),
                BrandId::OpenAi,
            ),
            (
                make_plane(
                    skarn_protocol::PlaneId::gemini_cli_acp(),
                    PlaneKind::GeminiCliAcp,
                    "Gemini CLI",
                ),
                BrandId::Gemini,
            ),
        ];
        for (plane, expected_brand) in &cases {
            assert_eq!(workspace_pill_brand(plane), *expected_brand);
            assert_eq!(workspace_pill_brand(plane), brand_for_plane(plane.kind));
        }

        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.set_cached_planes_for_test(cases.iter().map(|(p, _)| p.clone()).collect(), cx);
            b.draft_plane_id = Some(skarn_protocol::PlaneId::antigravity_acp());
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("composer-workspace-plane-icon-antigravity")
                .is_some(),
            "plane pill must render Antigravity brand icon"
        );
        assert!(vcx
            .debug_bounds("composer-workspace-plane-icon-skarn")
            .is_none());

        bridge.update(&mut vcx, |b, cx| {
            b.draft_plane_id = Some(skarn_protocol::PlaneId::codex_app_server());
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("composer-workspace-plane-icon-openai")
                .is_some(),
            "plane pill must switch to Codex/OpenAI brand icon"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn composer_suppresses_duplicate_launch_pill_and_keeps_tasks_clean(
        cx: &mut gpui::TestAppContext,
    ) {
        assert!(!task_peak_effective_streaming(true, true));
        assert!(task_peak_effective_streaming(true, false));
        assert!(!task_peak_effective_streaming(false, true));
        assert!(!should_show_task_peak_pill(
            false,
            task_peak_effective_streaming(true, true)
        ));
        assert!(should_show_task_peak_pill(
            true,
            task_peak_effective_streaming(true, true)
        ));

        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        let sid = SessionId::new("sess_launch_dedup").expect("sid");
        let req = skarn_protocol::RequestId::new("req_launch_dedup").expect("req");
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let mut session = make_queue_test_session(
            sid.clone(),
            Some(req),
            Some(skarn_protocol::AgentPhase::Thinking),
            agy_id.clone(),
        );
        session.launch_state = Some(skarn_protocol::PlaneLaunchStateDto {
            plane_id: agy_id.clone(),
            stage: skarn_protocol::PlaneLaunchStage::Initializing,
            started_at_ms: 1_000,
        });

        bridge.update(&mut vcx, |b, cx| {
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            b.snapshot.sessions = vec![session.clone()];
            b.active_session_id = Some(sid.clone());
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        // While the inline launch row is active and there are no todos,
        // the composer top-right pill stays hidden so "Starting Antigravity…" never appears twice.
        assert!(
            vcx.debug_bounds("composer-task-peek-pill").is_none(),
            "composer top-right pill must not duplicate inline startup status"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // With todos present during launch, the pill shows task progress (not "Starting ...").
        let todos = vec![
            make_hud_test_todo("1", "Inspect files", TodoStatusDto::Completed),
            make_hud_test_todo("2", "Apply patch", TodoStatusDto::InProgress),
        ];
        let summary = summarize_todos(&todos);
        assert_eq!(format_task_peak_count_label(&summary, true), "1/2");
        assert!(!format_task_peak_count_label(&summary, true).contains("Starting"));
        bridge.update(&mut vcx, |b, cx| {
            let mut with_todos = session.clone();
            with_todos.todos = todos;
            b.snapshot.sessions = vec![with_todos];
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-task-peek-pill").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // Settling clears launch state cleanly with zero animations.
        bridge.update(&mut vcx, |b, cx| {
            let mut settled = session;
            settled.launch_state = None;
            settled.active_request_id = None;
            settled.state = None;
            b.snapshot.sessions = vec![settled];
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-task-peek-pill").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn workspace_hud_usage_observer_updates_and_settles_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        let active_plane_id = bridge.read_with(&vcx, |b, _| b.active_session_plane().id);
        let key_before = bridge.read_with(&vcx, |b, _| b.composer_observer_key());

        // Seed low-quota snapshot for active plane and verify observer key changes.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_usage_for_test(
                PlaneUsageSnapshotDto {
                    plane_id: active_plane_id.clone(),
                    status: PlaneUsageStatus::Available,
                    groups: vec![skarn_protocol::UsageGroupDto {
                        name: None,
                        windows: vec![UsageWindowDto::new(
                            UsageWindowKind::FiveHour,
                            "5h",
                            14.0,
                            Some(67_200),
                            None,
                        )],
                    }],
                    credits_label: None,
                    plan_label: Some("pro".into()),
                    updated_at_epoch_secs: Some(60_000),
                    note: None,
                },
                cx,
            );
        });
        let key_after = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(
            key_before, key_after,
            "composer_observer_key must change when active plane usage updates"
        );

        // Open Workspace HUD popover, render frame, then close and assert 0 idle animations.
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_popover)
            .is_some());

        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(None, true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "usage HUD must settle to 0 idle animations"
        );
    }

    #[test]
    fn plane_update_pill_badge_and_version_delta_match_spec() {
        assert_eq!(plane_update_pill_token(0), None);
        assert_eq!(plane_update_pill_token(1), Some("1 update".to_owned()));
        assert_eq!(plane_update_pill_token(3), Some("3 updates".to_owned()));

        let avail = PlaneUpdateInfoDto {
            plane_id: skarn_protocol::PlaneId::antigravity_acp(),
            installed_version: Some("1.6.3".into()),
            latest_version: Some("1.6.4".into()),
            state: PlaneUpdateState::UpdateAvailable,
            can_self_update: true,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            available_models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
            models_refreshing: false,
            last_refresh_status: None,
            login_flow: None,
        };
        assert_eq!(
            format_plane_version_delta(&avail),
            Some("1.6.3 → 1.6.4".to_owned())
        );

        let current = PlaneUpdateInfoDto {
            state: PlaneUpdateState::UpToDate,
            latest_version: Some("1.6.3".into()),
            ..avail.clone()
        };
        assert_eq!(
            format_plane_version_delta(&current),
            Some("v1.6.3".to_owned())
        );

        let claude_desc = PlaneDescriptor {
            id: skarn_protocol::PlaneId::claude_agent_cli(),
            kind: PlaneKind::ClaudeAgentCli,
            display_name: "Claude Agent".into(),
            capabilities: PlaneCapabilities::default(),
            available: true,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(plane_display_label(&claude_desc), "Claude Agent");
    }

    #[gpui::test]
    async fn workspace_hud_plane_updates_observer_busy_state_and_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_updates_available_count()),
            0
        );
        let key_before = bridge.read_with(&vcx, |b, _| b.composer_observer_key());

        let mut updates = std::collections::BTreeMap::new();
        updates.insert(
            skarn_protocol::PlaneId::antigravity_acp(),
            PlaneUpdateInfoDto {
                plane_id: skarn_protocol::PlaneId::antigravity_acp(),
                installed_version: Some("1.6.3".into()),
                latest_version: Some("1.6.4".into()),
                state: PlaneUpdateState::UpdateAvailable,
                can_self_update: true,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(60_000),
                auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                available_models: Vec::new(),
                slash_commands: Vec::new(),
                account_label: None,
                models_refreshing: false,
                last_refresh_status: None,
                login_flow: None,
            },
        );
        updates.insert(
            skarn_protocol::PlaneId::claude_agent_cli(),
            PlaneUpdateInfoDto {
                plane_id: skarn_protocol::PlaneId::claude_agent_cli(),
                installed_version: Some("2.1.358".into()),
                latest_version: Some("2.1.359".into()),
                state: PlaneUpdateState::UpdateAvailable,
                can_self_update: true,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(60_000),
                auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                available_models: Vec::new(),
                slash_commands: Vec::new(),
                account_label: None,
                models_refreshing: false,
                last_refresh_status: None,
                login_flow: None,
            },
        );

        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(updates, cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_updates_available_count()),
            2
        );
        let key_after = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(
            key_before, key_after,
            "composer_observer_key must change when plane_updates change"
        );

        // Create a real session, mark it streaming on Claude Agent, and verify busy detection.
        bridge.update(&mut vcx, |b, cx| {
            b.new_session(cx);
            let sid = b.active_session_id.clone().expect("active session");
            let sess = b
                .snapshot
                .sessions
                .iter_mut()
                .find(|s| s.session_id == sid)
                .expect("session present in snapshot");
            sess.plane_id = skarn_protocol::PlaneId::claude_agent_cli();
            sess.active_request_id = Some(skarn_protocol::RequestId::new("req-busy-ui").unwrap());
        });
        assert!(bridge.read_with(&vcx, |b, _| {
            b.is_plane_streaming(&skarn_protocol::PlaneId::claude_agent_cli())
        }));
        assert!(!bridge.read_with(&vcx, |b, _| {
            b.is_plane_streaming(&skarn_protocol::PlaneId::antigravity_acp())
        }));
        let key_busy = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(
            key_after, key_busy,
            "composer_observer_key must change when a plane with an update enters streaming"
        );

        // Open Workspace HUD popover with updates + busy state, draw, close, assert 0 idle.
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_popover)
            .is_some());

        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(None, true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "plane updater HUD must settle to 0 idle animations"
        );
    }

    #[test]
    fn two_panel_switcher_scopes_planes_providers_and_quick_search_threshold() {
        assert!(!should_show_model_quick_search(0));
        assert!(!should_show_model_quick_search(10));
        assert!(should_show_model_quick_search(11));
        assert!(should_use_narrow_single_panel(500.0));
        assert!(!should_use_narrow_single_panel(900.0));
        assert!(should_flip_flyout_left(500.0, 900.0));
        assert!(!should_flip_flyout_left(20.0, 900.0));

        // Coding plane labels strictly use "Claude Agent" (never legacy name).
        let claude_desc = PlaneDescriptor {
            id: skarn_protocol::PlaneId::claude_agent_cli(),
            kind: PlaneKind::ClaudeAgentCli,
            display_name: "Claude Agent".into(),
            capabilities: PlaneCapabilities::default(),
            available: true,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(plane_display_label(&claude_desc), "Claude Agent");
        assert!(!plane_cli_hint(PlaneKind::ClaudeAgentCli).contains("Claude Code"));

        // Uninstalled coding plane exposes ZERO fabricated models and an honest hint.
        let agy_missing = PlaneDescriptor {
            id: skarn_protocol::PlaneId::antigravity_acp(),
            kind: PlaneKind::AntigravityAcp,
            display_name: "Antigravity".into(),
            capabilities: PlaneCapabilities::default(),
            available: false,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        let (rows, note) = scoped_models_for_target(
            &ModelFlyoutTarget::Plane(agy_missing.id.clone()),
            std::slice::from_ref(&agy_missing),
            &[],
            "nvidia",
        );
        assert!(rows.is_empty());
        assert_eq!(note.as_deref(), Some("Not installed"));
        assert_eq!(
            plane_setup_detail(PlaneKind::AntigravityAcp, true),
            "Sign in to load your Antigravity models."
        );
        assert!(plane_setup_detail(PlaneKind::AntigravityAcp, false).contains("Not installed"));

        // Installed but signed-out Antigravity shows zero legacy models and prompts sign-in.
        let agy_auth_req = PlaneDescriptor {
            available: true,
            auth_state: skarn_protocol::PlaneAuthState::AuthRequired,
            ..agy_missing.clone()
        };
        let (auth_rows, auth_note) = scoped_models_for_target(
            &ModelFlyoutTarget::Plane(agy_auth_req.id.clone()),
            &[agy_auth_req],
            &[],
            "nvidia",
        );
        assert!(auth_rows.is_empty());
        assert_eq!(
            auth_note.as_deref(),
            Some("Sign in to load your Antigravity models.")
        );

        // Installed authenticated Antigravity groups live Gemini 4 / Claude 5.5 effort tiers cleanly.
        let agy_ready = PlaneDescriptor {
            available: true,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: vec![
                skarn_protocol::PlaneModelOptionDto {
                    id: "gemini-4-hydrogen-low".into(),
                    display_name: "Gemini 4 Hydrogen".into(),
                    description: None,
                    base_id: Some("gemini-4-hydrogen".into()),
                    effort: Some("low".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                },
                skarn_protocol::PlaneModelOptionDto {
                    id: "gemini-4-hydrogen-high".into(),
                    display_name: "Gemini 4 Hydrogen".into(),
                    description: None,
                    base_id: Some("gemini-4-hydrogen".into()),
                    effort: Some("high".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                },
                skarn_protocol::PlaneModelOptionDto {
                    id: "claude-sonnet-5-5-high".into(),
                    display_name: "Claude Sonnet 5.5".into(),
                    description: None,
                    base_id: Some("claude-sonnet-5-5".into()),
                    effort: Some("high".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                },
            ],
            ..agy_missing
        };
        let (agy_rows, agy_note) = scoped_models_for_target(
            &ModelFlyoutTarget::Plane(agy_ready.id.clone()),
            &[agy_ready],
            &[],
            "nvidia",
        );
        assert!(agy_note.is_none());
        assert_eq!(agy_rows.len(), 2);
        let h_row = agy_rows
            .iter()
            .find(|r| r.display_name == "Gemini 4 Hydrogen")
            .expect("grouped Gemini 4 Hydrogen row");
        assert_eq!(h_row.id, "gemini-4-hydrogen-high");
        assert_eq!(h_row.effort_variants.len(), 2);
        assert!(agy_rows.iter().any(|r| r.builder_brand == BrandId::Gemini));
        assert!(agy_rows.iter().any(|r| r.builder_brand == BrandId::Claude));
        assert!(agy_rows
            .iter()
            .all(|r| !r.id.contains("2.5") && !r.id.contains("4-6")));

        // Aggregator BYOK provider (NVIDIA NIM) resolves exact model-builder logos.
        let byok_models = vec![
            skarn_protocol::ModelDto {
                id: "meta/llama-3.3-70b".into(),
                display_name: "meta/llama-3.3-70b".into(),
                available: true,
                context_window: Some(128_000),
                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                supports_vision: false,
                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                model_category: skarn_protocol::ModelCategoryDto::Chat,
                reasoning_capability: skarn_protocol::ReasoningCapabilityDto::default(),
            },
            skarn_protocol::ModelDto {
                id: "nvidia/nemotron-4-340b".into(),
                display_name: "nvidia/nemotron-4-340b".into(),
                available: true,
                context_window: Some(128_000),
                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                supports_vision: false,
                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                model_category: skarn_protocol::ModelCategoryDto::Chat,
                reasoning_capability: skarn_protocol::ReasoningCapabilityDto::default(),
            },
        ];
        let (nim_rows, nim_note) = scoped_models_for_target(
            &ModelFlyoutTarget::Provider("nvidia".into()),
            &[],
            &byok_models,
            "nvidia",
        );
        assert!(nim_note.is_none());
        assert_eq!(nim_rows[0].builder_brand, BrandId::Meta);
        assert_eq!(nim_rows[1].builder_brand, BrandId::Nvidia);

        // Unconfigured BYOK provider yields zero fabricated models.
        let (ollama_rows, ollama_note) = scoped_models_for_target(
            &ModelFlyoutTarget::Provider("ollama".into()),
            &[],
            &byok_models,
            "nvidia",
        );
        assert!(ollama_rows.is_empty());
        assert!(ollama_note.is_some());
    }

    #[gpui::test]
    async fn two_panel_switcher_atomic_switch_quick_search_and_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        // Seed 12 OpenRouter models to confirm quick search renders ONLY when > 10.
        let many_models: Vec<skarn_protocol::ModelDto> = (0..12)
            .map(|i| skarn_protocol::ModelDto {
                id: format!("openai/gpt-test-{i}"),
                display_name: format!("GPT Test {i}"),
                available: true,
                context_window: Some(128_000),
                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                supports_vision: false,
                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                model_category: skarn_protocol::ModelCategoryDto::Chat,
                reasoning_capability: skarn_protocol::ReasoningCapabilityDto {
                    kind: ReasoningKindDto::Levels,
                    supported_levels: vec!["low".into(), "medium".into(), "high".into()],
                    default_level: Some("medium".into()),
                    mandatory: false,
                    supports_custom_passthrough: false,
                },
            })
            .collect();
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.bootstrap.active_provider_id = Some("openrouter".into());
                b.bootstrap.models = many_models;
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        // Open Level 1 + Level 2 scoped to OpenRouter (12 models -> quick search visible).
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.open_model_switcher_default(window, cx);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-level1").is_some());
        assert!(vcx.debug_bounds("composer-model-level2").is_some());
        assert!(vcx.debug_bounds("composer-model-quick-search").is_some());
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_some());

        // Focus a coding plane (<= 10 models -> quick search MUST be hidden).
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(
                    skarn_protocol::PlaneId::claude_agent_cli(),
                ));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-quick-search").is_none());
        // Browsing a different plane must hide the Effort bar so it cannot mutate the active model.
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_none());

        // First Escape closes Level 2 while keeping Level 1 open; second closes Level 1.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.cancel_turn(&CancelTurn, window, cx);
                assert_eq!(v.active_popover, Some(ActivePopover::Model));
                assert!(v.model_flyout_target.is_none());
                v.cancel_turn(&CancelTurn, window, cx);
                assert_eq!(v.active_popover, None);
            });
        });

        // Atomic plane + model selection: switching to unavailable external plane leaves model untouched.
        let before_model = bridge.read_with(&vcx, |b, _| b.effective_model_id());
        let bad_res = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(
                    skarn_protocol::PlaneId::new("nonexistent_plane").unwrap(),
                    "should-not-stick".into(),
                    cx,
                )
            })
        });
        assert!(bad_res.is_err());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.effective_model_id()),
            before_model
        );

        // Selecting a valid model on NativeSkarn succeeds atomically.
        let ok_res = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(
                    skarn_protocol::PlaneId::native_skarn(),
                    "openai/gpt-test-3".into(),
                    cx,
                )
            })
        });
        assert!(ok_res.is_ok());
        assert_eq!(
            bridge
                .read_with(&vcx, |b, _| b.effective_model_id())
                .as_deref(),
            Some("openai/gpt-test-3")
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_session_plane().id),
            skarn_protocol::PlaneId::native_skarn()
        );

        // Strict 0 idle animations once settled.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "two-panel switcher must settle to 0 idle animations"
        );
    }

    #[gpui::test]
    async fn composer_card_and_recovery_bar_fit_narrow_260px_and_320px_docks(
        cx: &mut gpui::TestAppContext,
    ) {
        for width in [260.0_f32, 320.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(360.0)),
            };
            let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
                std::rc::Rc::new(std::cell::RefCell::new(None));
            let bridge_sink = bridge_cell.clone();
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    register_keybindings(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            *bridge_sink.borrow_mut() = Some(bridge.clone());
                            cx.new(|cx| ComposerView::new_compact(bridge, cx))
                        },
                    )
                })
                .await
                .expect("open compact composer window");

            let bridge = bridge_cell.borrow().clone().expect("bridge");
            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            bridge.update(&mut vcx, |b, cx| {
                b.new_session(cx);
                if let Some(sess) = b.snapshot.sessions.first_mut() {
                    sess.last_error = Some(skarn_protocol::ProtocolErrorDto {
                        code: "rate_limited".into(),
                        message: "Upstream rate limit hit; retry in a moment or switch models."
                            .into(),
                        retryable: true,
                        ..Default::default()
                    });
                }
                cx.notify();
            });
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

            let card = vcx.debug_bounds("composer-card").expect("composer-card");
            assert!(
                f32::from(card.left()) >= -0.5 && f32::from(card.right()) <= width + 0.5,
                "composer@{width}: card overflowed dock (card={card:?})"
            );
            if let Some(rec) = vcx.debug_bounds("composer-recovery-bar") {
                assert!(
                    f32::from(rec.left()) >= -0.5 && f32::from(rec.right()) <= width + 0.5,
                    "composer@{width}: recovery bar overflowed dock (rec={rec:?})"
                );
            }
            assert_eq!(
                bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
                0
            );
        }
    }

    #[gpui::test]
    async fn level2_aligns_to_top_and_setup_in_settings_opens_target_plane(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;

        // Force Antigravity unavailable via deterministic mock metadata so no real
        // PlaneUpdater Tokio probe runs on Linux's strict headless test scheduler.
        bridge.update(&mut vcx, |b, cx| {
            let agy_missing = make_antigravity_descriptor(
                false,
                skarn_protocol::PlaneAuthState::NotInstalled,
                None,
            );
            b.set_cached_planes_for_test(vec![PlaneDescriptor::native_skarn(), agy_missing], cx);
            b.set_plane_updates_for_test(std::collections::BTreeMap::new(), cx);
        });
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.open_model_switcher_default(window, cx);
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(
                    skarn_protocol::PlaneId::antigravity_acp(),
                ));
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        let l1 = vcx
            .debug_bounds("composer-model-level1")
            .expect("level1 bounds");
        let l2 = vcx
            .debug_bounds("composer-model-level2")
            .expect("level2 bounds");
        assert!(
            (f32::from(l1.top()) - f32::from(l2.top())).abs() <= 1.5,
            "level2 top ({:?}) must align cleanly with level1 top ({:?})",
            l2.top(),
            l1.top()
        );

        let setup_btn = vcx
            .debug_bounds("composer-model-setup-plane-btn")
            .expect("Set up in Settings button");
        vcx.simulate_click(setup_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);
        bridge.read_with(&vcx, |b, _| {
            assert!(b.settings_open);
            assert_eq!(b.settings_tab, SettingsTab::Providers);
            assert_eq!(
                b.settings_focused_plane,
                Some(skarn_protocol::PlaneId::antigravity_acp())
            );
        });
    }

    #[gpui::test]
    async fn workspace_hud_skarn_native_does_not_truncate_and_idle_footer_has_no_stray_pills(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        // Idle composer footer: zero stray capsules below context trigger or card.
        let footer = root.read_with(&vcx, |v, _| v.last_footer_bounds.borrow().clone());
        let card = footer.card.expect("card bounds");
        let row = footer.row.expect("footer row bounds");
        let context = footer.context.expect("context trigger bounds");
        assert!(f32::from(context.bottom()) <= f32::from(row.bottom()) + 0.5);
        assert!(f32::from(row.bottom()) <= f32::from(card.bottom()) + 0.5);
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());
        assert!(vcx.debug_bounds("composer-recovery-bar").is_none());
        assert!(root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
            .is_none());

        // Open Workspace HUD popover and verify "Skarn Native" has ample un-truncated width.
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        let hud = root.read_with(&vcx, |v, _| v.last_hud_bounds.borrow().clone());
        let pop = hud.workspace_popover.expect("workspace popover");
        let native_row = hud.skarn_native_row.expect("skarn native row");
        let native_lbl = hud.skarn_native_label.expect("skarn native label");
        assert!(
            f32::from(native_lbl.size.width) >= 64.0,
            "Skarn Native label truncated unexpectedly: width={:?} row={native_row:?} pop={pop:?}",
            native_lbl.size.width
        );
        assert!(
            f32::from(native_lbl.right()) <= f32::from(native_row.right()) + 0.5,
            "Skarn Native label overflowed row: lbl={native_lbl:?} row={native_row:?}"
        );
        // Outer popover is 336px with 1px border on each side (inner inset_0 box = 334px).
        assert!(
            f32::from(pop.size.width) >= 334.0,
            "workspace popover too narrow: width={:?} pop={pop:?}",
            pop.size.width
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    fn make_queue_test_session(
        sid: skarn_protocol::SessionId,
        active_req: Option<skarn_protocol::RequestId>,
        phase: Option<skarn_protocol::AgentPhase>,
        plane_id: skarn_protocol::PlaneId,
    ) -> skarn_protocol::AgentSessionLiveDto {
        let state = phase.map(|state| skarn_protocol::AgentStateDto {
            request_id: active_req
                .clone()
                .unwrap_or_else(|| skarn_protocol::RequestId::new("req_q_state").unwrap()),
            session_id: sid.clone(),
            turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
            state,
            tool_name: None,
        });
        skarn_protocol::AgentSessionLiveDto {
            session_id: sid,
            title: "Queue test session".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: active_req,
            active_turn_id: state.as_ref().map(|s| s.turn_id.clone()),
            state,
            messages: Vec::new(),
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id,
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        }
    }

    #[gpui::test]
    async fn reply_while_running_queues_preserves_reply_and_auto_dispatches_on_clean_done(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let sid_1 = skarn_protocol::SessionId::new("sess_q_1").unwrap();
        let sid_2 = skarn_protocol::SessionId::new("sess_q_2").unwrap();
        let req_1 = skarn_protocol::RequestId::new("req_q_run_1").unwrap();
        let running_1 = make_queue_test_session(
            sid_1.clone(),
            Some(req_1.clone()),
            Some(skarn_protocol::AgentPhase::Thinking),
            skarn_protocol::PlaneId::native_skarn(),
        );
        let idle_2 = make_queue_test_session(
            sid_2.clone(),
            None,
            None,
            skarn_protocol::PlaneId::native_skarn(),
        );

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let sid_init = sid_1.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(500.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![running_1, idle_2];
                            b.active_session_id = Some(sid_init);
                            cx.notify();
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.set_reply_target("t_prev".into(), "Original answer text".into(), cx);
            });
            composer.update(cx, |c, cx| {
                c.focus(window, cx);
                c.content = "Follow up on step 2".into();
                c.enqueue_current_prompt(window, cx);
            });
        });
        draw(&mut vcx);

        assert!(composer.read_with(&vcx, |c, _| c.content.is_empty()));
        assert!(bridge.read_with(&vcx, |b, _| b.active_reply_target().is_none()));
        assert!(vcx.debug_bounds("composer-queued-prompts").is_some());
        assert!(vcx.debug_bounds("queued-prompt-row-0").is_some());
        let queued = bridge.read_with(&vcx, |b, _| b.active_queued_prompts().to_vec());
        assert_eq!(queued.len(), 1);
        assert!(queued[0].has_reply());
        assert_eq!(queued[0].text, "Follow up on step 2");

        // Switching sessions preserves each session's queue independently.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sid_2.clone());
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.active_queued_prompts().is_empty()));
        assert!(vcx.debug_bounds("composer-queued-prompts").is_none());

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sid_1.clone());
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_queued_prompts().len()),
            1
        );

        // Clean turn completion auto-dispatches head queued prompt with exact reply quote block.
        let done_env = skarn_protocol::EventEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            core_instance_id: skarn_protocol::CoreInstanceId::new("core_q_test").unwrap(),
            sequence: 99,
            request_id: Some(req_1.clone()),
            workspace_id: None,
            session_id: Some(sid_1.clone()),
            payload: skarn_protocol::FrontendEvent::AgentTurnDone(
                skarn_protocol::AgentTurnDoneDto {
                    request_id: req_1,
                    session_id: sid_1.clone(),
                    turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
                    total_tokens: 10,
                    cost_usd: 0.0,
                    num_tools: 0,
                    approved: 0,
                    denied: 0,
                    completed: true,
                    end_message: "Done".into(),
                    model_id: Some("test/model".into()),
                    error: None,
                    context_usage: None,
                },
            ),
        };
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::TurnDone { envelope: done_env }],
                    cx,
                );
            });
        });
        draw(&mut vcx);

        let dispatched = bridge.read_with(&vcx, |b, _| b.dispatched_prompts.clone());
        assert_eq!(dispatched.len(), 1);
        assert!(
            dispatched[0].starts_with("> Replying to previous response:\n> Original answer text")
        );
        assert!(dispatched[0].ends_with("Follow up on step 2"));
    }

    #[gpui::test]
    async fn reply_steer_preserves_reply_on_steerable_turn_and_falls_back_to_queue_when_blocked(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let created = runtime
            .dispatch_result(skarn_protocol::RequestEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: Some(runtime.core_instance_id()),
                request_id: skarn_protocol::RequestId::new("req_new_steer").unwrap(),
                workspace_id: None,
                session_id: None,
                payload: skarn_protocol::FrontendCommand::NewSession,
            })
            .expect("new session");
        let sid = match created {
            skarn_protocol::CommandResultDto::NewSession(ns) => ns.session_id,
            _ => panic!("expected NewSession"),
        };
        let req_id = skarn_protocol::RequestId::new("req_steer_active").unwrap();
        let rt_for_assert = runtime.clone();
        let sid_for_win = sid.clone();
        let req_for_win = req_id.clone();

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(500.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![make_queue_test_session(
                                sid_for_win.clone(),
                                Some(req_for_win),
                                Some(skarn_protocol::AgentPhase::Thinking),
                                skarn_protocol::PlaneId::native_skarn(),
                            )];
                            b.active_session_id = Some(sid_for_win);
                            cx.notify();
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // A. Steerable native turn preserves reply_to inside the steering note.
        assert!(bridge.read_with(&vcx, |b, _| b.can_steer_active_turn()));
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.set_reply_target("t_r1".into(), "Original reply".into(), cx);
            });
            composer.update(cx, |c, cx| {
                c.focus(window, cx);
                c.content = "Focus on tests".into();
                c.submit_current_prompt(window, cx);
            });
        });
        draw(&mut vcx);
        assert!(composer.read_with(&vcx, |c, _| c.content.is_empty()));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_steering_notes().len()),
            1
        );
        assert!(bridge.read_with(&vcx, |b, _| b.active_steering_notes()[0].has_reply()));
        let rt_notes = rt_for_assert.queued_steering_notes(&sid);
        assert_eq!(rt_notes.len(), 1);
        assert!(rt_notes[0]
            .text
            .contains("> Replying to previous response:"));
        assert!(rt_notes[0].text.contains("Original reply"));
        assert!(rt_notes[0].text.contains("Focus on tests"));

        // B. Approval-paused turn cannot steer -> auto-enqueues into Follow-Up Queue with zero loss.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                if let Some(s) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    s.state = Some(skarn_protocol::AgentStateDto {
                        request_id: req_id.clone(),
                        session_id: sid.clone(),
                        turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
                        state: skarn_protocol::AgentPhase::AwaitingApproval,
                        tool_name: Some("write_file".into()),
                    });
                }
                b.set_reply_target("t_r2".into(), "Paused quote".into(), cx);
            });
            composer.update(cx, |c, cx| {
                c.content = "Wait check docs".into();
                c.submit_current_prompt(window, cx);
            });
        });
        draw(&mut vcx);
        assert!(!bridge.read_with(&vcx, |b, _| b.can_steer_active_turn()));
        assert!(composer.read_with(&vcx, |c, _| c.content.is_empty()));
        let queued = bridge.read_with(&vcx, |b, _| b.active_queued_prompts().to_vec());
        assert_eq!(queued.len(), 1);
        assert!(queued[0].has_reply());
        assert_eq!(queued[0].text, "Wait check docs");

        // C. Non-steerable external plane -> auto-enqueues into Follow-Up Queue with zero loss.
        let ext_plane_id = skarn_protocol::PlaneId::claude_agent_cli();
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.set_cached_planes_for_test(
                    vec![PlaneDescriptor {
                        id: ext_plane_id.clone(),
                        kind: PlaneKind::ClaudeAgentCli,
                        display_name: "Claude Agent".into(),
                        capabilities: PlaneCapabilities {
                            streaming: true,
                            checkpoints: false,
                            approvals: false,
                            vision: false,
                            worktrees: true,
                            steering: false,
                        },
                        available: true,
                        resolved_path: None,
                        auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                        models: Vec::new(),
                        slash_commands: Vec::new(),
                        account_label: None,
                    }],
                    cx,
                );
                if let Some(s) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    s.plane_id = ext_plane_id;
                    s.state = Some(skarn_protocol::AgentStateDto {
                        request_id: req_id.clone(),
                        session_id: sid.clone(),
                        turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
                        state: skarn_protocol::AgentPhase::Thinking,
                        tool_name: None,
                    });
                }
                b.set_reply_target("t_r3".into(), "External quote".into(), cx);
            });
            composer.update(cx, |c, cx| {
                c.content = "Run follow-up after Claude".into();
                c.submit_current_prompt(window, cx);
            });
        });
        draw(&mut vcx);
        assert!(!bridge.read_with(&vcx, |b, _| b.can_steer_active_turn()));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_queued_prompts().len()),
            2
        );
        assert!(bridge.read_with(&vcx, |b, _| b.active_queued_prompts()[1].has_reply()));
    }

    #[gpui::test]
    async fn cancel_active_turn_pauses_queue_and_edit_restores_text_and_reply(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let created = runtime
            .dispatch_result(skarn_protocol::RequestEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: Some(runtime.core_instance_id()),
                request_id: skarn_protocol::RequestId::new("req_new_cancel_q").unwrap(),
                workspace_id: None,
                session_id: None,
                payload: skarn_protocol::FrontendCommand::NewSession,
            })
            .expect("new session");
        let sid = match created {
            skarn_protocol::CommandResultDto::NewSession(ns) => ns.session_id,
            _ => panic!("expected NewSession"),
        };
        let req_id = skarn_protocol::RequestId::new("req_cancel_1").unwrap();
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let sid_init = sid.clone();
        let req_init = req_id.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(500.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![make_queue_test_session(
                                sid_init.clone(),
                                Some(req_init),
                                Some(skarn_protocol::AgentPhase::Thinking),
                                skarn_protocol::PlaneId::native_skarn(),
                            )];
                            b.active_session_id = Some(sid_init);
                            cx.notify();
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let reply = crate::runtime_bridge::ComposerReplyTarget::new(
                    Some(sid.clone()),
                    "t_edit".into(),
                    "Quoted response".into(),
                );
                assert!(b
                    .enqueue_prompt(
                        sid.clone(),
                        "Second step".into(),
                        Some(reply),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        cx,
                    )
                    .is_some());
            });
        });
        draw(&mut vcx);

        // Stop active turn + emit cancelled AgentTurnDone -> queue stays paused, never auto-fires.
        let cancel_env = skarn_protocol::EventEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            core_instance_id: skarn_protocol::CoreInstanceId::new("core_cancel_q").unwrap(),
            sequence: 1,
            request_id: Some(req_id.clone()),
            workspace_id: None,
            session_id: Some(sid.clone()),
            payload: skarn_protocol::FrontendEvent::AgentTurnDone(
                skarn_protocol::AgentTurnDoneDto {
                    request_id: req_id,
                    session_id: sid.clone(),
                    turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                    num_tools: 0,
                    approved: 0,
                    denied: 0,
                    completed: false,
                    end_message: "Stopped by user".into(),
                    model_id: Some("test/model".into()),
                    error: None,
                    context_usage: None,
                },
            ),
        };
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.stop_active_turn(cx);
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::TurnDone {
                        envelope: cancel_env,
                    }],
                    cx,
                );
            });
        });
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.dispatched_prompts.is_empty()));
        assert!(bridge.read_with(&vcx, |b, _| b.is_active_queue_paused()));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_queued_prompts().len()),
            1
        );

        // Error turn completion also keeps queue paused and does not auto-fire.
        let err_env = skarn_protocol::EventEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            core_instance_id: skarn_protocol::CoreInstanceId::new("core_err_q").unwrap(),
            sequence: 2,
            request_id: Some(skarn_protocol::RequestId::new("req_err_1").unwrap()),
            workspace_id: None,
            session_id: Some(sid.clone()),
            payload: skarn_protocol::FrontendEvent::AgentTurnDone(
                skarn_protocol::AgentTurnDoneDto {
                    request_id: skarn_protocol::RequestId::new("req_err_1").unwrap(),
                    session_id: sid.clone(),
                    turn_id: skarn_protocol::TurnId::new("t_q_err").unwrap(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                    num_tools: 0,
                    approved: 0,
                    denied: 0,
                    completed: false,
                    end_message: "Provider auth error".into(),
                    model_id: Some("test/model".into()),
                    error: Some(skarn_protocol::ProtocolErrorDto::new(
                        "auth_error",
                        "Provider auth error",
                        false,
                    )),
                    context_usage: None,
                },
            ),
        };
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::TurnDone { envelope: err_env }],
                    cx,
                );
            });
        });
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.dispatched_prompts.is_empty()));
        assert!(bridge.read_with(&vcx, |b, _| b.is_active_queue_paused()));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_queued_prompts().len()),
            1
        );

        // Clicking Edit removes from queue and restores exact text + reply_to pill in composer.
        let edit_btn = vcx
            .debug_bounds("queued-prompt-edit-0")
            .expect("edit queued prompt button");
        vcx.simulate_click(edit_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);

        assert!(bridge.read_with(&vcx, |b, _| b.active_queued_prompts().is_empty()));
        assert_eq!(
            composer.read_with(&vcx, |c, _| c.content.to_string()),
            "Second step"
        );
        let restored_reply = bridge
            .read_with(&vcx, |b, _| b.active_reply_target().cloned())
            .expect("reply restored");
        assert_eq!(restored_reply.turn_id, "t_edit");
        assert_eq!(restored_reply.full_text, "Quoted response");
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
    }

    #[gpui::test]
    async fn idle_composer_with_empty_queue_renders_zero_stray_rows_and_zero_animations(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let sid = skarn_protocol::SessionId::new("sess_idle_q").unwrap();
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let sid_init = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(500.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![make_queue_test_session(
                                sid_init.clone(),
                                None,
                                None,
                                skarn_protocol::PlaneId::native_skarn(),
                            )];
                            b.active_session_id = Some(sid_init);
                            cx.notify();
                        });
                        *bc.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| ComposerView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-queued-prompts").is_none());
        assert!(vcx.debug_bounds("composer-queue-paused-bar").is_none());
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
            0
        );
        let k1 = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        let k2 = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_eq!(k1, k2);
    }

    fn make_antigravity_update_info(
        auth_state: skarn_protocol::PlaneAuthState,
        account_label: Option<&str>,
        models: Vec<skarn_protocol::PlaneModelOptionDto>,
    ) -> PlaneUpdateInfoDto {
        PlaneUpdateInfoDto {
            plane_id: skarn_protocol::PlaneId::antigravity_acp(),
            installed_version: Some("1.6.5".into()),
            latest_version: Some("1.6.5".into()),
            state: PlaneUpdateState::UpToDate,
            can_self_update: false,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: None,
            auth_state,
            available_models: models,
            slash_commands: Vec::new(),
            account_label: account_label.map(str::to_owned),
            models_refreshing: false,
            last_refresh_status: None,
            login_flow: None,
        }
    }

    fn make_antigravity_descriptor(
        available: bool,
        auth_state: skarn_protocol::PlaneAuthState,
        resolved_path: Option<&str>,
    ) -> PlaneDescriptor {
        PlaneDescriptor {
            id: skarn_protocol::PlaneId::antigravity_acp(),
            kind: PlaneKind::AntigravityAcp,
            display_name: "Antigravity".into(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: true,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available,
            resolved_path: resolved_path.map(str::to_owned),
            auth_state,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        }
    }

    #[gpui::test]
    async fn execution_plane_popover_transitions_cleanly_on_plane_updates_changed(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let codex_id = skarn_protocol::PlaneId::codex_app_server();
        let native_desc = PlaneDescriptor::native_skarn();
        let codex_missing = PlaneDescriptor {
            id: codex_id.clone(),
            kind: PlaneKind::CodexAppServer,
            display_name: "Codex".into(),
            capabilities: PlaneCapabilities::default(),
            available: false,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        let agy_auth_req = make_antigravity_descriptor(
            true,
            skarn_protocol::PlaneAuthState::AuthRequired,
            Some("agy"),
        );

        // Start with Antigravity AuthRequired and Codex NotInstalled.
        bridge.update(&mut vcx, |b, cx| {
            b.set_cached_planes_for_test(vec![native_desc, agy_auth_req, codex_missing], cx);
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::AuthRequired,
                    None,
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        assert!(vcx
            .debug_bounds("composer-plane-login-btn-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("composer-plane-setup-btn-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("composer-plane-auth-required-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("composer-plane-install-btn-codex_app_server")
            .is_some());
        assert!(vcx
            .debug_bounds("composer-plane-setup-btn-codex_app_server")
            .is_some());

        // Transition Antigravity to Authenticated via plane_updates even with stale AuthRequired usage.
        let key_before = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_usage_for_test(
                PlaneUsageSnapshotDto {
                    plane_id: agy_id.clone(),
                    status: PlaneUsageStatus::AuthRequired,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: None,
                    note: Some("Run 'agy acp --login' to view quota".into()),
                },
                cx,
            );
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    vec![skarn_protocol::PlaneModelOptionDto {
                        id: "gemini-helium-high".into(),
                        display_name: "Gemini Helium High".into(),
                        description: None,
                        base_id: Some("gemini-helium".into()),
                        effort: Some("high".into()),
                        supported_efforts: Vec::new(),
                        default_effort: None,
                    }],
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        let key_after = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(key_before, key_after);

        let merged = bridge
            .read_with(&vcx, |b, _| b.merged_plane(&agy_id))
            .expect("merged antigravity");
        assert!(merged.is_authenticated());
        assert!(merged.is_ready());
        assert!(!merged.is_auth_required());
        assert_eq!(
            merged.descriptor.account_label.as_deref(),
            Some("Google AI Pro · Trial")
        );
        assert!(!bridge.read_with(&vcx, |b, _| b.is_plane_auth_required(&agy_id)));

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("composer-plane-login-btn-antigravity_acp")
                .is_none(),
            "Authenticated Antigravity row must hide Sign in button"
        );
        assert!(
            vcx.debug_bounds("composer-plane-setup-btn-antigravity_acp")
                .is_none(),
            "Authenticated Antigravity row must hide Set up button"
        );
        assert!(
            vcx.debug_bounds("composer-plane-auth-required-antigravity_acp")
                .is_none(),
            "Authenticated Antigravity row must hide Sign-in required badge"
        );
        assert!(
            vcx.debug_bounds("composer-plane-row-antigravity_acp")
                .is_some(),
            "Authenticated Antigravity row must remain visible and clickable"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn empty_chat_plane_and_model_switch_persists_without_ghost_session(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let settings_path = settings_dir.path().join("settings.json");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path.clone(),
        ));
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(960.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        *bc.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| ComposerView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let helium_model = skarn_protocol::PlaneModelOptionDto {
            id: "gemini-helium-high".into(),
            display_name: "Gemini Helium High".into(),
            description: None,
            base_id: Some("gemini-helium".into()),
            effort: Some("high".into()),
            supported_efforts: Vec::new(),
            default_effort: None,
        };

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.snapshot.sessions.clear();
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    vec![helium_model.clone()],
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });

        let key_before = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        let res = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(agy_id.clone(), "gemini-helium-high".into(), cx)
            })
        });
        assert!(res.is_ok(), "empty-chat plane+model switch must succeed");
        let key_after = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(key_before, key_after);

        bridge.read_with(&vcx, |b, _| {
            assert!(b.active_session_id.is_none());
            assert!(
                b.snapshot.sessions.is_empty(),
                "must not create an empty ghost session"
            );
            assert!(
                b.toasts.items().is_empty(),
                "must emit zero error/warn toasts on empty-chat plane switch"
            );
            assert_eq!(b.active_session_plane().id, agy_id);
            assert_eq!(
                b.effective_model_id().as_deref(),
                Some("gemini-helium-high")
            );
            assert_eq!(
                b.bootstrap.settings.last_execution_plane.as_deref(),
                Some("antigravity_acp")
            );
        });

        // Verify persisted fallback: AuthRequired Antigravity falls back to Skarn Native.
        bridge.update(&mut vcx, |b, cx| {
            b.draft_plane_id = None;
            b.draft_model_id = None;
            b.bootstrap.settings.last_execution_plane = Some("antigravity_acp".into());
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::AuthRequired,
                    None,
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_session_plane().id),
            skarn_protocol::PlaneId::native_skarn()
        );

        // Restore Authenticated and verify turn 1 session creation uses draft plane + model.
        bridge.update(&mut vcx, |b, cx| {
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    vec![helium_model],
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
            b.draft_plane_id = Some(agy_id.clone());
            b.draft_model_id = Some("gemini-helium-high".into());
            b.draft_reasoning_effort = Some("high".into());
            assert_eq!(
                b.draft_create_session_args(),
                (
                    Some(agy_id.clone()),
                    Some("gemini-helium-high".into()),
                    Some("high".into()),
                ),
                "turn 1 session creation must carry draft plane, model, and effort"
            );
            b.create_session_with_isolation(WorkspaceIsolation::Direct, None, cx);
        });

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
        // Runtime persists the explicit `last_execution_plane` field in settings.json.
        let saved = skarn_settings::Settings::load_from(&settings_path).expect("load settings");
        assert_eq!(
            saved.last_execution_plane.as_deref(),
            Some("antigravity_acp")
        );
    }

    #[gpui::test]
    async fn isolated_antigravity_usage_renders_tier_metadata_never_prompts_login(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        // Stale AuthRequired usage snapshot must never emit `"Run 'agy acp --login' to view quota"`
        // when the plane is authenticated.
        let stale_login_snap = PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: PlaneUsageStatus::AuthRequired,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: None,
            note: Some("Run 'agy acp --login' to view quota".into()),
        };
        let msg = usage_fallback_message_for_plane(&stale_login_snap, true);
        assert_eq!(msg, "Quota meter unavailable in isolated ACP mode");
        assert!(!msg.contains("agy acp --login"));

        let tier_only_snap = PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: PlaneUsageStatus::Unavailable,
            groups: Vec::new(),
            credits_label: None,
            plan_label: Some("Google AI Pro · Trial".into()),
            updated_at_epoch_secs: Some(60_000),
            note: Some("Quota meter unavailable in isolated ACP mode".into()),
        };
        assert_eq!(
            usage_fallback_message_for_plane(&tier_only_snap, true),
            "Quota meter unavailable in isolated ACP mode"
        );
        assert_eq!(usage_pill_low_quota_token(&tier_only_snap), None);

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
            b.draft_plane_id = Some(agy_id.clone());
            b.set_plane_usage_for_test(tier_only_snap, cx);
        });

        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        assert!(vcx.debug_bounds("composer-plane-usage-section").is_some());
        assert!(vcx.debug_bounds("composer-plane-usage-meta").is_some());
        assert!(vcx.debug_bounds("composer-plane-usage-fallback").is_some());
        assert!(vcx.debug_bounds("composer-plane-usage-refresh").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn plane_slash_commands_merge_filter_insert_and_submit_verbatim(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let settings_path = settings_dir.path().join("settings.json");
        // Point the Antigravity binary override at a nonexistent path inside the tempdir
        // so turn 1 verifies draft-plane verbatim forwarding without spawning a live `agy`
        // subprocess or leaving `active_request_id` stuck running before turn 2.
        let missing_agy = settings_dir.path().join("missing-agy-for-test");
        std::fs::write(
            &settings_path,
            serde_json::json!({
                "_v": skarn_settings::SCHEMA_VERSION,
                "plane_binaries": {
                    "antigravity": missing_agy.to_string_lossy()
                }
            })
            .to_string(),
        )
        .expect("write test settings");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let cc = composer_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(960.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let slash_commands = vec![
            skarn_protocol::PlaneSlashCommand {
                name: "swarm".into(),
                description: "Run parallel agents on a shared board".into(),
                input_hint: Some("<task>".into()),
            },
            skarn_protocol::PlaneSlashCommand {
                name: "teamwork".into(),
                description: "Invoke a team of agents".into(),
                input_hint: None,
            },
            skarn_protocol::PlaneSlashCommand {
                name: "boost".into(),
                description: "Multi-agent orchestrator for complex tasks".into(),
                input_hint: None,
            },
            skarn_protocol::PlaneSlashCommand {
                name: "compact".into(),
                description: "Native ACP compact command".into(),
                input_hint: None,
            },
        ];

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.snapshot.sessions.clear();
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            let mut info = make_antigravity_update_info(
                skarn_protocol::PlaneAuthState::Authenticated,
                Some("Google AI Pro · Trial"),
                vec![skarn_protocol::PlaneModelOptionDto {
                    id: "gemini-helium-high".into(),
                    display_name: "Gemini Helium High".into(),
                    description: None,
                    base_id: Some("gemini-helium".into()),
                    effort: Some("high".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                }],
            );
            info.slash_commands = slash_commands.clone();
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(agy_id.clone(), info);
            b.set_plane_updates_for_test(updates, cx);
            b.draft_plane_id = Some(agy_id.clone());
            b.draft_model_id = Some("gemini-helium-high".into());
        });

        // Typing `/` in empty chat lists Antigravity commands under the plane section header,
        // and plane `compact` overrides Skarn's built-in `compact` without duplication.
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/".into();
                v.selected_range = 1..1;
                v.refresh_completion_triggers(cx);
                assert_eq!(v.active_popover, Some(ActivePopover::Slash));
                let compact_items: Vec<_> = v
                    .slash_items
                    .iter()
                    .filter(|i| i.command == "/compact")
                    .collect();
                assert_eq!(compact_items.len(), 1);
                assert_eq!(compact_items[0].section, SlashItemSection::Plane);
                assert!(v
                    .slash_items
                    .iter()
                    .any(|i| i.command == "/swarm" && i.input_hint.as_deref() == Some("<task>")));
                assert!(v.slash_items.iter().any(|i| i.command == "/teamwork"));
                assert!(v.slash_items.iter().any(|i| i.command == "/boost"));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-slash-section-plane").is_some());
        assert!(vcx.debug_bounds("composer-slash-section-skarn").is_some());
        assert!(vcx.debug_bounds("slash-opt-command-swarm").is_some());

        // Prefix filter `/sw` ranks `swarm` first (even when descriptions contain `"switch"`),
        // `/swa` narrows strictly to `swarm`, and accepting inserts `"/swarm "` (trailing space).
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/sw".into();
                v.selected_range = 3..3;
                v.refresh_completion_triggers(cx);
                assert_eq!(v.slash_items[0].command, "/swarm");
                v.content = "/swa".into();
                v.selected_range = 4..4;
                v.refresh_completion_triggers(cx);
                assert_eq!(v.slash_items.len(), 1);
                assert_eq!(v.slash_items[0].command, "/swarm");
                v.accept_completion(&AcceptCompletion, window, cx);
                assert_eq!(v.content.as_ref(), "/swarm ");
                assert_eq!(v.active_popover, None);
            });
        });

        // Submitting `/swarm build X` from empty chat carries the draft Antigravity plane args
        // and forwards the prompt verbatim with zero local slash-command rejection.
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(
                b.draft_create_session_args(),
                (
                    Some(agy_id.clone()),
                    Some("gemini-helium-high".into()),
                    None
                ),
                "empty-chat send must target draft Antigravity plane and model"
            );
        });
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/swarm build X".into();
                v.selected_range = v.content.len()..v.content.len();
                v.refresh_completion_triggers(cx);
                v.send_prompt(&SendPrompt, window, cx);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(
                b.active_session_id.is_some(),
                "empty-chat send must create a session for turn 1"
            );
            assert_eq!(
                b.dispatched_prompts.last().map(String::as_str),
                Some("/swarm build X")
            );
            assert!(
                b.toasts.items().iter().all(|toast| {
                    let text = format!(
                        "{} {}",
                        toast.title,
                        toast.detail.as_deref().unwrap_or_default()
                    )
                    .to_ascii_lowercase();
                    !text.contains("slash")
                        && !text.contains("unknown command")
                        && !text.contains("could not switch execution plane")
                }),
                "plane slash command must not be rejected locally"
            );
        });

        // Active session: unknown `/custom-cmd` is forwarded verbatim without local rejection.
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/custom-cmd".into();
                v.selected_range = v.content.len()..v.content.len();
                v.refresh_completion_triggers(cx);
                assert!(v.slash_items.is_empty());
                v.send_prompt(&SendPrompt, window, cx);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(
                b.dispatched_prompts.last().map(String::as_str),
                Some("/custom-cmd")
            );
            assert!(b.toasts.items().iter().all(|toast| {
                let text = format!(
                    "{} {}",
                    toast.title,
                    toast.detail.as_deref().unwrap_or_default()
                )
                .to_ascii_lowercase();
                !text.contains("slash") && !text.contains("unknown command")
            }));
            assert_eq!(b.frame_telemetry.snapshot().active_animations, 0);
        });
    }

    #[gpui::test]
    async fn composer_observer_key_tracks_plane_slash_commands_and_retains_on_empty_refresh(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;

        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            b.draft_plane_id = Some(agy_id.clone());
        });
        let key_empty = bridge.read_with(&vcx, |b, _| b.composer_observer_key());

        bridge.update(&mut vcx, |b, cx| {
            let mut info = make_antigravity_update_info(
                skarn_protocol::PlaneAuthState::Authenticated,
                Some("Google AI Pro · Trial"),
                Vec::new(),
            );
            info.slash_commands = vec![skarn_protocol::PlaneSlashCommand {
                name: "swarm".into(),
                description: "Run swarm".into(),
                input_hint: None,
            }];
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(agy_id.clone(), info);
            b.set_plane_updates_for_test(updates, cx);
        });
        let key_with_cmds = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(key_empty, key_with_cmds);
        assert_eq!(
            bridge
                .read_with(&vcx, |b, _| b.active_plane_slash_commands())
                .len(),
            1
        );

        // Empty refresh update while still Authenticated retains cached non-empty slash_commands.
        bridge.update(&mut vcx, |b, cx| {
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        assert_eq!(
            bridge
                .read_with(&vcx, |b, _| b.active_plane_slash_commands())
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["swarm"]
        );

        // AuthRequired clears slash_commands immediately.
        bridge.update(&mut vcx, |b, cx| {
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::AuthRequired,
                    None,
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        assert!(bridge
            .read_with(&vcx, |b, _| b.active_plane_slash_commands())
            .is_empty());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn edit_prompt_enters_composer_edit_mode_restores_draft_and_disables_while_streaming(
        cx: &mut gpui::TestAppContext,
    ) {
        struct EditTestShell {
            transcript: Entity<crate::transcript::TranscriptView>,
            composer: Entity<ComposerView>,
        }
        impl Render for EditTestShell {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(self.transcript.clone()),
                    )
                    .child(self.composer.clone())
            }
        }

        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let sid = skarn_protocol::SessionId::new("sess_edit_ui_1").expect("sid");
        let user_msg_id = skarn_protocol::MessageId::new("m_edit_user_1").expect("user mid");
        let asst_msg_id = skarn_protocol::MessageId::new("m_edit_asst_1").expect("asst mid");
        let session = skarn_protocol::AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Edit UI session".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                skarn_protocol::MessageDto {
                    message_id: user_msg_id.clone(),
                    session_id: sid.clone(),
                    role: skarn_protocol::MessageRole::User,
                    text: "Original user prompt".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                skarn_protocol::MessageDto {
                    message_id: asst_msg_id,
                    session_id: sid.clone(),
                    role: skarn_protocol::MessageRole::Assistant,
                    text: "Assistant answer".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        };

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let composer_cell_clone = composer_cell.clone();
        let sid_open = sid.clone();
        let session_for_streaming = session.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        let transcript =
                            cx.new(|cx| crate::transcript::TranscriptView::new(bridge.clone(), cx));
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bridge_cell_clone.borrow_mut() = Some(bridge);
                        *composer_cell_clone.borrow_mut() = Some(composer.clone());
                        cx.new(|_| EditTestShell {
                            transcript,
                            composer,
                        })
                    },
                )
            })
            .await
            .expect("open edit test window");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();

        // Seed an unsent draft in the composer before clicking Edit.
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "my unsent draft".into();
                v.selected_range = v.content.len()..v.content.len();
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        // 1. Click Edit -> enters Composer edit mode with `Editing prompt` strip and loads prompt.
        let edit_btn = vcx
            .debug_bounds("transcript-action-edit")
            .expect("edit button bounds");
        vcx.simulate_click(edit_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_some());
        assert!(vcx.debug_bounds("composer-edit-cancel").is_some());
        assert!(vcx.update(|window, cx| composer.read(cx).focus_handle.is_focused(window)));
        assert_eq!(
            composer.read_with(&vcx, |v, _| v.content.to_string()),
            "Original user prompt"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // 2. Edit text in composer, then click Cancel -> restores unsent draft losslessly.
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "Changed draft while editing".into();
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        let cancel_btn = vcx
            .debug_bounds("composer-edit-cancel")
            .expect("cancel button bounds");
        vcx.simulate_click(cancel_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_none());
        assert_eq!(
            composer.read_with(&vcx, |v, _| v.content.to_string()),
            "my unsent draft"
        );

        // 3. Re-enter Edit mode and press Escape -> restores unsent draft losslessly.
        let edit_btn = vcx
            .debug_bounds("transcript-action-edit")
            .expect("edit button bounds");
        vcx.simulate_click(edit_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_some());
        vcx.simulate_keystrokes("escape");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_none());
        assert_eq!(
            composer.read_with(&vcx, |v, _| v.content.to_string()),
            "my unsent draft"
        );

        // 4. While streaming, Edit button is disabled and clicking does not enter edit mode.
        bridge.update(&mut vcx, |b, cx| {
            let mut streaming = session_for_streaming;
            streaming.active_request_id =
                Some(skarn_protocol::RequestId::new("req_live").expect("req"));
            b.snapshot.sessions = vec![streaming];
            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let edit_btn = vcx
            .debug_bounds("transcript-action-edit")
            .expect("edit button bounds while streaming");
        vcx.simulate_click(edit_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_edit_target().cloned()),
            None
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn slash_popup_arrow_navigation_targets_flat_child_index_across_sections(
        cx: &mut gpui::TestAppContext,
    ) {
        let plane_cmds: Vec<skarn_protocol::PlaneSlashCommand> = (0..6)
            .map(|i| skarn_protocol::PlaneSlashCommand {
                name: format!("cmd{i}"),
                description: format!("Plane command {i}"),
                input_hint: None,
            })
            .collect();
        let items = build_slash_items_with_plane("", &[], &plane_cmds, true);
        // Child 0 = "Slash commands" header, child 1 = Plane section header,
        // children 2..=7 = 6 plane commands, child 8 = Skarn section header, child 9 = first Skarn cmd.
        assert_eq!(slash_scroll_child_index(&items, 0), 2);
        assert_eq!(slash_scroll_child_index(&items, 5), 7);
        assert_eq!(slash_scroll_child_index(&items, 6), 9);
        assert_eq!(slash_scroll_child_index(&[], 0), 0);

        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let agy_open = agy_id.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            let mut agy_desc = make_antigravity_descriptor(
                                true,
                                skarn_protocol::PlaneAuthState::Authenticated,
                                Some("agy"),
                            );
                            agy_desc.slash_commands = plane_cmds;
                            b.set_cached_planes_for_test(
                                vec![PlaneDescriptor::native_skarn(), agy_desc],
                                cx,
                            );
                            b.draft_plane_id = Some(agy_open.clone());
                            cx.notify();
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open slash scroll test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let composer = composer_cell.borrow().clone().unwrap();
        let bridge = bridge_cell.borrow().clone().unwrap();

        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/".into();
                v.selected_range = 1..1;
                v.refresh_completion_triggers(cx);
                assert_eq!(v.active_popover, Some(ActivePopover::Slash));
                assert_eq!(v.completion_index, 0);
                window.focus(&v.focus_handle, cx);
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        // Press Down across all plane rows into the Skarn section (past the 260px viewport).
        for _ in 0..8 {
            vcx.simulate_keystrokes("down");
        }
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(composer.read_with(&vcx, |v, _| v.completion_index), 8);
        let offset_after_down = composer.read_with(&vcx, |v, _| v.slash_popup_scroll.offset().y);
        assert!(
            offset_after_down < px(0.0),
            "expected scroll offset to advance past visible rows, got {offset_after_down:?}"
        );

        // Re-render must not snap scroll offset back to 0.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let offset_after_rerender =
            composer.read_with(&vcx, |v, _| v.slash_popup_scroll.offset().y);
        assert_eq!(offset_after_rerender, offset_after_down);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn isolated_antigravity_usage_renders_zero_percent_5h_and_weekly_windows(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let snap = skarn_protocol::PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: PlaneUsageStatus::Available,
            groups: vec![skarn_protocol::UsageGroupDto {
                name: Some("Gemini Models".into()),
                windows: vec![
                    skarn_protocol::UsageWindowDto::new(
                        UsageWindowKind::FiveHour,
                        "5h",
                        0.0,
                        Some(1_798_582_517),
                        None,
                    ),
                    skarn_protocol::UsageWindowDto::new(
                        UsageWindowKind::Weekly,
                        "7d",
                        33.44,
                        Some(1_799_076_530),
                        None,
                    ),
                ],
            }],
            credits_label: None,
            plan_label: Some("Example AI Pro · Trial".into()),
            updated_at_epoch_secs: Some(1_798_582_200),
            note: None,
        };
        let now_secs = 1_798_582_200;
        let row_5h = format_usage_window_row(&snap.groups[0].windows[0], now_secs);
        let row_7d = format_usage_window_row(&snap.groups[0].windows[1], now_secs);
        assert_eq!(row_5h, "5h · Limit reached · resets in 5m");
        assert_eq!(row_7d, "7d · 33% left · resets in 5d 17h");
        assert!(!row_5h.contains("UTC") && !row_7d.contains("UTC"));

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let agy_open = agy_id.clone();
        let snap_open = snap.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            let mut agy_desc = make_antigravity_descriptor(
                                true,
                                skarn_protocol::PlaneAuthState::Authenticated,
                                Some("agy"),
                            );
                            agy_desc.account_label = Some("Example AI Pro · Trial".into());
                            b.set_cached_planes_for_test(
                                vec![PlaneDescriptor::native_skarn(), agy_desc],
                                cx,
                            );
                            b.draft_plane_id = Some(agy_open.clone());
                            b.set_plane_usage_for_test(snap_open, cx);
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open usage test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let composer = composer_cell.borrow().clone().unwrap();
        let bridge = bridge_cell.borrow().clone().unwrap();
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), cx.reduce_motion());
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-plane-usage-section").is_some());
        assert!(vcx.debug_bounds("composer-plane-usage-meta").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_usage(&agy_id).status),
            PlaneUsageStatus::Available
        );
        assert!(bridge
            .read_with(&vcx, |b, _| b.plane_usage(&agy_id).note)
            .is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn workspace_popover_open_refreshes_stale_usage_once_with_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let base = 1_790_000_000_i64;
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let make_snap = |updated_at: i64| PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: PlaneUsageStatus::Available,
            groups: vec![skarn_protocol::UsageGroupDto {
                name: Some("Gemini Models".into()),
                windows: vec![UsageWindowDto::new(
                    UsageWindowKind::FiveHour,
                    "5h",
                    72.0,
                    Some(updated_at + 7_200),
                    None,
                )],
            }],
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(updated_at),
            note: None,
        };

        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        // Seed authenticated Antigravity plane with a stale snapshot (> 60s old).
        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            b.draft_plane_id = Some(agy_id.clone());
            b.set_plane_usage_for_test(make_snap(base - 61), cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| b.is_plane_usage_stale(&agy_id, base)));

        // 1. Closed -> open triggers exactly one background stale-aware refresh.
        let triggered_first = vcx.update(|window, cx| {
            let triggered = root.update(cx, |v, cx| v.open_workspace_popover_at(true, base, cx));
            window.refresh();
            let _ = window.draw(cx);
            triggered
        });
        assert!(triggered_first);
        assert!(bridge.read_with(&vcx, |b, _| b.is_plane_usage_refreshing(&agy_id)));
        assert!(vcx.debug_bounds("composer-plane-usage-refresh").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // 2. Repeated renders and calling open while already open do not re-trigger.
        let triggered_while_open = vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
            root.update(cx, |v, cx| v.open_workspace_popover_at(true, base, cx))
        });
        assert!(!triggered_while_open);

        // 3. Closing and reopening while in flight coalesces cleanly (no duplicate refresh).
        let triggered_in_flight = vcx.update(|_, cx| {
            root.update(cx, |v, cx| {
                v.set_active_popover(None, true);
                v.open_workspace_popover_at(true, base, cx)
            })
        });
        assert!(!triggered_in_flight);

        // 4. Settling with a fresh snapshot clears refreshing state; reopening within 60s skips.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_usage_for_test(make_snap(base), cx);
        });
        assert!(!bridge.read_with(&vcx, |b, _| b.is_plane_usage_refreshing(&agy_id)));
        assert!(!bridge.read_with(&vcx, |b, _| b.is_plane_usage_stale(&agy_id, base + 30)));
        let triggered_fresh = vcx.update(|window, cx| {
            let triggered = root.update(cx, |v, cx| {
                v.set_active_popover(None, true);
                v.open_workspace_popover_at(true, base + 30, cx)
            });
            window.refresh();
            let _ = window.draw(cx);
            triggered
        });
        assert!(!triggered_fresh);
        assert!(!bridge.read_with(&vcx, |b, _| b.is_plane_usage_refreshing(&agy_id)));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // 5. Reopening once the 60s TTL elapses triggers a single refresh again.
        let triggered_expired = vcx.update(|_, cx| {
            root.update(cx, |v, cx| {
                v.set_active_popover(None, true);
                v.open_workspace_popover_at(true, base + 60, cx)
            })
        });
        assert!(triggered_expired);
        assert!(bridge.read_with(&vcx, |b, _| b.is_plane_usage_refreshing(&agy_id)));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn external_plane_suppresses_no_provider_and_auto_switches_models_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, dir.path(), 1100.0, 720.0, Vec::new()).await;

        let mut agy = PlaneDescriptor::native_skarn();
        agy.id = skarn_protocol::PlaneId::antigravity_acp();
        agy.kind = PlaneKind::AntigravityAcp;
        agy.display_name = "Antigravity".into();
        agy.available = true;
        agy.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        agy.models = vec![skarn_protocol::PlaneModelOptionDto {
            id: "gemini-4-hydrogen-high".into(),
            display_name: "Gemini 4 Hydrogen (High)".into(),
            description: None,
            base_id: Some("gemini-4-hydrogen".into()),
            effort: Some("high".into()),
            supported_efforts: Vec::new(),
            default_effort: None,
        }];

        let mut claude = PlaneDescriptor::native_skarn();
        claude.id = skarn_protocol::PlaneId::claude_agent_cli();
        claude.kind = PlaneKind::ClaudeAgentCli;
        claude.display_name = "Claude Agent".into();
        claude.available = true;
        claude.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        claude.models = Vec::new();

        let mut codex = PlaneDescriptor::native_skarn();
        codex.id = skarn_protocol::PlaneId::codex_app_server();
        codex.kind = PlaneKind::CodexAppServer;
        codex.display_name = "Codex".into();
        codex.available = true;
        codex.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        codex.models = vec![skarn_protocol::PlaneModelOptionDto {
            id: "gpt-5.4".into(),
            display_name: "GPT-5.4".into(),
            description: None,
            base_id: None,
            effort: None,
            supported_efforts: Vec::new(),
            default_effort: None,
        }];

        // Set up zero BYOK keys, active external plane -> has_configured_provider() MUST be true.
        let _ = rt;
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_cached_planes_for_test(
                    vec![
                        PlaneDescriptor::native_skarn(),
                        agy.clone(),
                        claude.clone(),
                        codex.clone(),
                    ],
                    cx,
                );
                b.draft_plane_id = Some(agy.id.clone());
                b.draft_model_id = Some("gemini-4-hydrogen-high".into());
                assert!(b.has_configured_provider());
                assert_eq!(
                    b.effective_model_id().as_deref(),
                    Some("gemini-4-hydrogen-high")
                );

                // Switching Antigravity -> Claude MUST reconcile model away from Gemini.
                b.set_session_plane(claude.id.clone())
                    .expect("switch to claude");
                let claude_model = b.effective_model_id().expect("claude model");
                assert!(
                    !claude_model.contains("gemini"),
                    "stale Gemini model leaked onto Claude: {claude_model}"
                );
                assert_eq!(claude_model, "sonnet");

                // Codex model selection updates draft model cleanly.
                b.select_plane_and_model(codex.id.clone(), "gpt-5.4".into(), cx)
                    .expect("select codex model");
                assert_eq!(b.effective_model_id().as_deref(), Some("gpt-5.4"));

                // Claude evergreen aliases contain updated official names without legacy pins.
                let claude_rows = plane_model_entries(&claude);
                let ids: Vec<&str> = claude_rows.iter().map(|r| r.id.as_str()).collect();
                assert!(ids.contains(&"sonnet"));
                assert!(ids.contains(&"opus"));
                assert!(ids.contains(&"haiku"));
                assert!(ids.contains(&"fable"));
                assert!(ids.contains(&"opusplan"));
            });
        });
    }

    #[gpui::test]
    async fn model_and_workspace_popovers_dismiss_on_outside_click_and_toggle_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1100.0), px(720.0)),
        };
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell_clone = composer_cell.clone();
        let _ = dir;
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        let composer = cx.new(|cx| ComposerView::new(bridge, cx));
                        *composer_cell_clone.borrow_mut() = Some(composer.clone());
                        cx.new(|_| BottomAnchoredTestShell { composer })
                    },
                )
            })
            .await
            .expect("open window");
        let root = composer_cell.borrow().clone().expect("composer");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        struct BottomAnchoredTestShell {
            composer: Entity<ComposerView>,
        }
        impl Render for BottomAnchoredTestShell {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(self.composer.clone())
            }
        }

        // 1. Model selector ("Plane & Provider") popover: open, toggle closed, reopen, outside-click dismiss.
        let model_trigger = vcx
            .debug_bounds("composer-model-trigger")
            .expect("model trigger bounds");
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Model)
        );
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking model trigger while open must toggle closed"
        );
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Model)
        );
        vcx.simulate_click(point(px(16.0), px(16.0)), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking outside model popover must dismiss it"
        );

        // 1b. Clicking inside level1/level2 keeps Model popover open; clicking inside
        // composer (card padding, input area, sibling pills) immediately dismisses it.
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Model)
        );
        if let Some(l1) = vcx.debug_bounds("composer-model-level1") {
            let inside_l1 = point(l1.left() + px(12.0), l1.top() + px(12.0));
            vcx.simulate_mouse_down(inside_l1, MouseButton::Left, gpui::Modifiers::none());
            vcx.simulate_mouse_up(inside_l1, MouseButton::Left, gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Model),
                "clicking inside level1 panel must keep model popover open"
            );
        }
        if let Some(l2) = vcx.debug_bounds("composer-model-level2") {
            let inside_l2 = point(l2.left() + px(12.0), l2.top() + px(12.0));
            vcx.simulate_mouse_down(inside_l2, MouseButton::Left, gpui::Modifiers::none());
            vcx.simulate_mouse_up(inside_l2, MouseButton::Left, gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Model),
                "clicking inside level2 panel must keep model popover open"
            );
        }
        let footer_b = root.read_with(&vcx, |v, _| v.last_footer_bounds.borrow().clone());
        let card_b = footer_b.card.expect("composer-card bounds");
        let l1_b = root.read_with(&vcx, |v, _| v.model_level1_bounds.get());
        let l2_b = root.read_with(&vcx, |v, _| v.model_level2_bounds.get());
        let inside_composer_pt = footer_b
            .attach
            .map(|b| b.center())
            .or_else(|| {
                footer_b
                    .input_area
                    .map(|b| point(b.right() - px(16.0), b.center().y))
            })
            .unwrap_or_else(|| point(card_b.right() - px(16.0), card_b.bottom() - px(16.0)));
        assert!(
            !l1_b.is_some_and(|b| b.contains(&inside_composer_pt))
                && !l2_b.is_some_and(|b| b.contains(&inside_composer_pt)),
            "probe point must lie inside composer but outside model panels"
        );
        vcx.simulate_mouse_down(
            inside_composer_pt,
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        vcx.simulate_mouse_up(
            inside_composer_pt,
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking inside composer (outside model panels) must dismiss model popover"
        );

        // Also verify clicking the composer input trough directly dismisses Model popover.
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let input_b = root
            .read_with(&vcx, |v, _| v.last_footer_bounds.borrow().input_area)
            .expect("composer input bounds");
        let input_right = point(input_b.right() - px(12.0), input_b.center().y);
        vcx.simulate_mouse_down(input_right, MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_up(input_right, MouseButton::Left, gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking composer textarea inside composer must dismiss model popover"
        );

        // 2. EXECUTION PLANE popover: open, toggle closed, reopen, outside-click dismiss.
        let ws_pill = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_pill)
            .expect("workspace pill bounds");
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Workspace)
        );
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking workspace pill while open must toggle closed"
        );
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Workspace)
        );
        vcx.simulate_click(point(px(16.0), px(16.0)), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking outside EXECUTION PLANE popover must dismiss it"
        );
    }

    #[gpui::test]
    async fn folderless_workspace_allows_auto_and_autopilot_permission_modes(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, dir.path(), 1100.0, 720.0, Vec::new()).await;

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.close_folder(cx);
                assert!(b.is_scratch_mode());
                assert!(b.set_permission_mode(AgentModeDto::Auto, cx));
                assert_eq!(b.permission_mode, AgentModeDto::Auto);
                assert!(b.set_permission_mode(AgentModeDto::Autopilot, cx));
                assert_eq!(b.permission_mode, AgentModeDto::Autopilot);
            });
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.pending_trust_prompt_mode),
            None
        );
    }

    #[gpui::test]
    async fn reasoning_effort_picker_and_reconciliation_across_planes(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1100.0, 720.0, Vec::new()).await;

        let mut agy = PlaneDescriptor::native_skarn();
        agy.id = skarn_protocol::PlaneId::antigravity_acp();
        agy.kind = PlaneKind::AntigravityAcp;
        agy.display_name = "Antigravity".into();
        agy.available = true;
        agy.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        agy.models = vec![
            skarn_protocol::PlaneModelOptionDto {
                id: "gemini-4-hydrogen-low".into(),
                display_name: "Gemini 4 Hydrogen".into(),
                description: None,
                base_id: Some("gemini-4-hydrogen".into()),
                effort: Some("low".into()),
                supported_efforts: Vec::new(),
                default_effort: None,
            },
            skarn_protocol::PlaneModelOptionDto {
                id: "gemini-4-hydrogen-high".into(),
                display_name: "Gemini 4 Hydrogen".into(),
                description: None,
                base_id: Some("gemini-4-hydrogen".into()),
                effort: Some("high".into()),
                supported_efforts: Vec::new(),
                default_effort: None,
            },
        ];

        let mut claude = PlaneDescriptor::native_skarn();
        claude.id = skarn_protocol::PlaneId::claude_agent_cli();
        claude.kind = PlaneKind::ClaudeAgentCli;
        claude.display_name = "Claude Agent".into();
        claude.available = true;
        claude.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        claude.models = Vec::new();

        let mut codex = PlaneDescriptor::native_skarn();
        codex.id = skarn_protocol::PlaneId::codex_app_server();
        codex.kind = PlaneKind::CodexAppServer;
        codex.display_name = "Codex".into();
        codex.available = true;
        codex.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        codex.models = vec![
            skarn_protocol::PlaneModelOptionDto {
                id: "gpt-6.3-astra".into(),
                display_name: "GPT-6.3-Astra".into(),
                description: None,
                base_id: None,
                effort: None,
                supported_efforts: vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                    "max".into(),
                    "ultra".into(),
                    "persistent".into(),
                ],
                default_effort: Some("low".into()),
            },
            skarn_protocol::PlaneModelOptionDto {
                id: "gpt-6-luna".into(),
                display_name: "GPT-6-Luna".into(),
                description: None,
                base_id: None,
                effort: None,
                supported_efforts: vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                    "max".into(),
                ],
                default_effort: Some("medium".into()),
            },
            skarn_protocol::PlaneModelOptionDto {
                id: "codex-plain".into(),
                display_name: "Codex Plain".into(),
                description: None,
                base_id: None,
                effort: None,
                supported_efforts: Vec::new(),
                default_effort: None,
            },
        ];

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.snapshot.sessions.clear();
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    agy.clone(),
                    claude.clone(),
                    codex.clone(),
                ],
                cx,
            );
            b.draft_plane_id = Some(agy.id.clone());
            b.draft_model_id = Some("gemini-4-hydrogen-high".into());
        });

        // Antigravity: slug-grouped pills render, generic inline effort bar stays hidden.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.open_model_switcher_default(window, cx);
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(agy.id.clone()));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_reasoning_effort()),
            None
        );

        // Antigravity -> Claude: reconciles to Claude's default ("medium") and renders effort bar.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.set_session_plane(claude.id.clone())
                    .expect("switch to claude");
                assert_eq!(b.effective_model_id().as_deref(), Some("sonnet"));
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("medium"));
                cx.notify();
            });
            root.update(cx, |v, _cx| {
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(claude.id.clone()));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_some());

        // User picks `xhigh` on Claude -> remembered for `(claude, sonnet)`.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_reasoning_effort(Some("xhigh".into()), cx);
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("xhigh"));
            });
        });

        // Claude -> Codex (`gpt-6.3-astra`): reconciles to Codex's default ("low") and renders picker.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(codex.id.clone(), "gpt-6.3-astra".into(), cx)
                    .expect("switch to codex");
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("low"));
            });
            root.update(cx, |v, _cx| {
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(codex.id.clone()));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_some());

        // Selecting `ultra` on `gpt-6.3-astra` is preserved, then switching to `gpt-6-luna`
        // (which omits `ultra`) reconciles to `gpt-6-luna`'s default ("medium").
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_reasoning_effort(Some("ultra".into()), cx);
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("ultra"));

                b.select_plane_and_model(codex.id.clone(), "gpt-6-luna".into(), cx)
                    .expect("switch to gpt-6-luna");
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("medium"));

                // Back to `gpt-6.3-astra` restores remembered `ultra`.
                b.select_plane_and_model(codex.id.clone(), "gpt-6.3-astra".into(), cx)
                    .expect("switch back to gpt-6.3-astra");
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("ultra"));

                // Back to Claude restores remembered `xhigh`.
                b.set_session_plane(claude.id.clone())
                    .expect("switch back to claude");
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("xhigh"));
            });
        });

        // A model with zero advertised effort control cleanly hides the bar and resolves to None.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(codex.id.clone(), "codex-plain".into(), cx)
                    .expect("switch to codex-plain");
                assert_eq!(b.active_reasoning_effort(), None);
            });
            root.update(cx, |v, _cx| {
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(codex.id.clone()));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_none());
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.set_active_popover(None, cx.reduce_motion());
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }
}
