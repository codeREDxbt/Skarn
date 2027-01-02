#[cfg(test)]
mod cases {
    use super::super::*;
    use crate::updates::UpdateCheckResult;
    use skarn_ai::updates::ReleaseAsset;
    use skarn_protocol::PlaneUpdateInfoDto;

    #[gpui::test]
    async fn settings_updates_tab_renders_and_respects_local_only_and_prefs(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let prefs_path = dir.path().join("gpui-preferences.json");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));

        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| SettingsModalView::new(b, cx))
                })
            })
            .await
            .expect("open settings modal test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut vcx).expect("settings modal root");
        let bridge = view.read_with(&vcx, |v, _| v.bridge.clone());

        // Switch to Updates tab and verify default disabled state renders cleanly.
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Updates, cx);
            assert!(b.check_updates_on_startup);
        });
        vcx.run_until_parked();

        // Toggle startup auto-check off and verify persistence in gpui-preferences.json.
        bridge.update(&mut vcx, |b, cx| {
            b.set_check_updates_on_startup(false, cx);
            assert!(!b.check_updates_on_startup);
        });
        let prefs_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).expect("gpui-preferences.json"))
                .expect("valid json");
        assert_eq!(prefs_json["checkUpdatesOnStartup"], false);

        // Verify local_only immediately blocks check_for_updates and updates UI state.
        bridge.update(&mut vcx, |b, cx| {
            b.set_local_only(true, cx);
            b.check_for_updates(cx);
            assert_eq!(b.update_status, UpdateStatus::BlockedLocalOnly);
        });
        vcx.run_until_parked();

        // Verify UpdateAvailable state renders cleanly (including Download & Install CTA path).
        bridge.update(&mut vcx, |b, cx| {
            b.set_local_only(false, cx);
            b.update_status = UpdateStatus::UpdateAvailable(Box::new(UpdateCheckResult {
                current_version: "0.2.0".into(),
                latest_tag: "v0.2.1".into(),
                newer: true,
                release_url: format!("{REPOSITORY_URL}/releases/tag/v0.2.1"),
                installer_available: true,
                installer: Some(ReleaseAsset {
                    name: "Skarn-Setup-0.2.1.exe".into(),
                    download_url: "https://example.invalid/Skarn-Setup-0.2.1.exe".into(),
                    size: 1024,
                }),
                checksum: None,
                checksums_manifest: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt".into(),
                    size: 128,
                }),
                checksums_signature: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt.minisig".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt.minisig".into(),
                    size: 256,
                }),
                release_notes: Some("• Faster thumbnails\n• Release notes in Settings".into()),
            }));
            cx.notify();
        });
        vcx.run_until_parked();
    }

    fn assert_no_overflow(
        label: &str,
        viewport_w: f32,
        viewport_h: f32,
        check_vertical_fit: bool,
        cap: &SettingsBoundsCapture,
        rows: &[crate::ui::primitives::RowBoundsSnapshot],
    ) {
        let eps = 0.5;
        let modal = cap.modal_body.expect("modal_body bounds");
        let rail = cap.tab_rail.expect("tab_rail bounds");
        let content = cap.content_viewport.expect("content_viewport bounds");

        assert!(
            f32::from(modal.left()) >= -eps
                && f32::from(modal.right()) <= viewport_w + eps
                && f32::from(modal.top()) >= -eps
                && f32::from(modal.bottom()) <= viewport_h + eps,
            "[{label}] modal_body {modal:?} escaped window {viewport_w}x{viewport_h}"
        );
        assert!(
            f32::from(rail.left()) >= f32::from(modal.left()) - eps
                && f32::from(rail.right()) <= f32::from(content.left()) + eps
                && f32::from(rail.top()) >= f32::from(modal.top()) - eps
                && f32::from(rail.bottom()) <= f32::from(modal.bottom()) + eps,
            "[{label}] tab_rail {rail:?} overflowed modal {modal:?} or overlapped content {content:?}"
        );
        assert!(
            f32::from(content.right()) <= f32::from(modal.right()) + eps
                && f32::from(content.top()) >= f32::from(modal.top()) - eps
                && f32::from(content.bottom()) <= f32::from(modal.bottom()) + eps,
            "[{label}] content_viewport {content:?} overflowed modal_body {modal:?}"
        );

        assert!(
            !cap.cards.is_empty(),
            "[{label}] expected probed cards to be non-empty"
        );
        for (name, b) in &cap.cards {
            assert!(
                f32::from(b.left()) >= f32::from(content.left()) - eps,
                "[{label}] card `{name}` {b:?} overflowed left of content_viewport {content:?}"
            );
            assert!(
                f32::from(b.right()) <= f32::from(content.right()) - 12.0 + eps,
                "[{label}] card `{name}` {b:?} overflowed right padding / scrollbar gutter of content_viewport {content:?}"
            );
            assert!(
                f32::from(b.right()) <= f32::from(modal.right()) + eps,
                "[{label}] card `{name}` {b:?} overflowed modal_body right edge {modal:?}"
            );
            if check_vertical_fit {
                assert!(
                    f32::from(b.bottom()) <= f32::from(content.bottom()) + eps,
                    "[{label}] card `{name}` {b:?} overflowed bottom of content_viewport {content:?}"
                );
                assert!(
                    f32::from(b.bottom()) <= f32::from(modal.bottom()) + eps,
                    "[{label}] card `{name}` {b:?} overflowed bottom of modal_body {modal:?}"
                );
            }
        }

        for row in rows {
            let card = row
                .card
                .unwrap_or_else(|| panic!("[{label}] row `{}` missing card bounds", row.label));
            let text_col = row
                .text_col
                .unwrap_or_else(|| panic!("[{label}] row `{}` missing text_col bounds", row.label));

            assert!(
                f32::from(card.left()) >= f32::from(content.left()) - eps
                    && f32::from(card.right()) <= f32::from(content.right()) - 12.0 + eps,
                "[{label}] row `{}` card {card:?} escaped content_viewport {content:?}",
                row.label
            );
            assert!(
                f32::from(text_col.left()) >= f32::from(card.left()) - eps
                    && f32::from(text_col.right()) <= f32::from(card.right()) - 10.0 + eps,
                "[{label}] row `{}` text_col {text_col:?} clipped against card {card:?}",
                row.label
            );
            assert!(
                f32::from(text_col.top()) >= f32::from(card.top()) - eps
                    && f32::from(text_col.bottom()) <= f32::from(card.bottom()) + eps,
                "[{label}] row `{}` text_col {text_col:?} clipped vertically inside card {card:?}",
                row.label
            );
            if let Some(action) = row.action {
                let horiz_clear = f32::from(text_col.right()) <= f32::from(action.left()) + eps;
                let vert_clear = f32::from(text_col.bottom()) <= f32::from(action.top()) + eps;
                assert!(
                    horiz_clear || vert_clear,
                    "[{label}] row `{}` text_col {text_col:?} overlapped action {action:?}",
                    row.label
                );
                assert!(
                    f32::from(action.right()) <= f32::from(card.right()) + eps
                        && f32::from(action.bottom()) <= f32::from(card.bottom()) + eps,
                    "[{label}] row `{}` action {action:?} overflowed card {card:?}",
                    row.label
                );
            }
        }
    }

    async fn run_bounds_sweep_for_size(
        cx: &mut gpui::TestAppContext,
        width: f32,
        height: f32,
        expect_updates_fit_vertically: bool,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(width), px(height)),
        };

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, _| {
                            b.provider_feedback = Some(Err(
                                "Endpoint timed out while validating API key against https://very-long-gateway.example.invalid/v1/models with extended diagnostic context."
                                    .to_string(),
                            ));
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "moonshotai/kimi-k3.1-pro-ultra-long-context-preview".into(),
                                display_name:
                                    "moonshotai/kimi-k3.1-pro-ultra-long-context-preview".into(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status:
                                    skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(128_000),
                                reasoning_capability:
                                    skarn_protocol::ReasoningCapabilityDto::default(),
                                supports_vision: false,
                            });
                            b.selected_model_id =
                                Some("moonshotai/kimi-k3.1-pro-ultra-long-context-preview".into());
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings bounds window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut vcx).expect("settings root");
        let bridge = view.read_with(&vcx, |v, _| v.bridge.clone());

        // 1. Providers tab
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Providers, cx);
            b.provider_feedback = Some(Err(
                "Endpoint timed out while validating API key against https://very-long-gateway.example.invalid/v1/models with extended diagnostic context."
                    .to_string(),
            ));
            cx.notify();
        });
        crate::ui::primitives::begin_row_bounds_capture();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let rows = crate::ui::primitives::take_row_bounds_capture();
        let cap = view.read_with(&vcx, |v, _| v.bounds_capture.borrow().clone());
        assert_no_overflow(
            &format!("{width}x{height}/providers"),
            width,
            height,
            false,
            &cap,
            &rows,
        );
        assert!(
            rows.iter().any(|r| r.label.contains("Connection failed")),
            "expected provider error callout to be measured"
        );

        // 2. Appearance tab across all 3 mineral themes
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Appearance, cx);
        });
        for variant in ThemeVariant::ALL {
            bridge.update(&mut vcx, |b, cx| b.set_theme(variant, cx));
            crate::ui::primitives::begin_row_bounds_capture();
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
            let rows = crate::ui::primitives::take_row_bounds_capture();
            let cap = view.read_with(&vcx, |v, _| v.bounds_capture.borrow().clone());
            assert_no_overflow(
                &format!("{width}x{height}/appearance/{}", variant.settings_key()),
                width,
                height,
                false,
                &cap,
                &rows,
            );
            assert!(
                rows.len() >= 2,
                "expected both appearance toggle rows to be measured"
            );
        }

        // 3. Updates tab (Disabled state)
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Updates, cx);
            b.update_status =
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into());
            cx.notify();
        });
        crate::ui::primitives::begin_row_bounds_capture();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let rows = crate::ui::primitives::take_row_bounds_capture();
        let cap = view.read_with(&vcx, |v, _| v.bounds_capture.borrow().clone());
        assert_no_overflow(
            &format!("{width}x{height}/updates/disabled"),
            width,
            height,
            expect_updates_fit_vertically,
            &cap,
            &rows,
        );
        assert!(
            rows.iter().any(|r| r.label.contains(UPDATES_PAUSED_TITLE))
                && rows
                    .iter()
                    .any(|r| r.label.contains("Check automatically on startup")),
            "expected both updates callout and auto-check toggle row to be measured"
        );

        // 4. Updates tab (UpdateAvailable with both action buttons)
        bridge.update(&mut vcx, |b, cx| {
            b.update_status = UpdateStatus::UpdateAvailable(Box::new(UpdateCheckResult {
                current_version: "0.2.0".into(),
                latest_tag: "v0.2.1".into(),
                newer: true,
                release_url: format!("{REPOSITORY_URL}/releases/tag/v0.2.1"),
                installer_available: true,
                installer: Some(ReleaseAsset {
                    name: "Skarn-Setup-0.2.1.exe".into(),
                    download_url: "https://example.invalid/Skarn-Setup-0.2.1.exe".into(),
                    size: 1024,
                }),
                checksum: None,
                checksums_manifest: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt".into(),
                    size: 128,
                }),
                checksums_signature: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt.minisig".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt.minisig".into(),
                    size: 256,
                }),
                release_notes: Some("• Faster thumbnails\n• Release notes in Settings".into()),
            }));
            cx.notify();
        });
        crate::ui::primitives::begin_row_bounds_capture();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let rows = crate::ui::primitives::take_row_bounds_capture();
        let cap = view.read_with(&vcx, |v, _| v.bounds_capture.borrow().clone());
        assert_no_overflow(
            &format!("{width}x{height}/updates/available"),
            width,
            height,
            expect_updates_fit_vertically,
            &cap,
            &rows,
        );
    }

    #[gpui::test]
    async fn settings_modal_all_tabs_zero_overflow_compact_and_standard(
        cx: &mut gpui::TestAppContext,
    ) {
        // Updates now hosts both Skarn Desktop App and Coding Plane CLIs (scrollable in StudioModal viewport).
        run_bounds_sweep_for_size(cx, 900.0, 620.0, false).await;
        run_bounds_sweep_for_size(cx, 1280.0, 800.0, false).await;
        run_bounds_sweep_for_size(cx, 640.0, 460.0, false).await;
    }

    #[test]
    fn settings_providers_have_unique_ids_and_zero_internal_jargon() {
        let mut ids = std::collections::HashSet::new();
        let mut labels = std::collections::HashSet::new();
        for preset in PROVIDER_PRESETS {
            assert!(
                ids.insert(preset.id),
                "duplicate provider preset id: {}",
                preset.id
            );
            assert!(
                labels.insert(preset.label),
                "duplicate provider preset label: {}",
                preset.label
            );
        }

        let copy_corpus = [
            SETTINGS_PROVIDERS_KEY_NOTE,
            SETTINGS_CODING_PLANES_NOTE,
            SETTINGS_CLI_UPDATES_NOTE,
            UPDATES_CHECKING_DETAIL,
            UPDATES_PAUSED_TITLE,
            UPDATES_SUBTITLE,
            UPDATES_AUTO_CHECK_DESC,
            crate::updates::UPDATES_DISABLED_MESSAGE,
            crate::live_browser::LIVE_BROWSER_EMPTY_TITLE,
            crate::live_browser::LIVE_BROWSER_EMPTY_DESC,
            crate::editor_window::EDITOR_EMPTY_SUBTITLE,
        ];
        let banned = [
            "GPUI",
            "viewport/input",
            "release channel not configured",
            "non-blocking",
            "in the browser",
            "WebView2",
            "lazy child",
            "0 / 0k",
            "No subagents yet",
        ];
        for text in copy_corpus {
            let lower = text.to_ascii_lowercase();
            for term in banned {
                assert!(
                    !lower.contains(&term.to_ascii_lowercase()),
                    "banned internal jargon `{term}` leaked in user-visible copy: {text:?}"
                );
            }
        }
        assert!(
            !copy_corpus.is_empty(),
            "copy corpus guard must stay non-empty"
        );
    }

    #[gpui::test]
    async fn settings_modal_clears_stale_provider_feedback_on_edit(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(Default::default(), move |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    *bridge_sink.borrow_mut() = Some(bridge.clone());
                    cx.new(|cx| SettingsModalView::new(bridge, cx))
                })
            })
            .await
            .expect("open settings modal window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");

        // Preset selection clears stale feedback.
        bridge.update(&mut vcx, |b, cx| {
            b.provider_feedback = Some(Err("stale failure".into()));
            cx.notify();
        });
        vcx.update(|_, cx| {
            modal.update(cx, |m, cx| m.apply_preset(&PROVIDER_PRESETS[0], cx));
        });
        assert!(bridge.read_with(&vcx, |b, _| b.provider_feedback.is_none()));

        // Direct text edits on base URL input clear stale feedback.
        bridge.update(&mut vcx, |b, cx| {
            b.provider_feedback = Some(Err("stale url failure".into()));
            cx.notify();
        });
        vcx.update(|window, cx| {
            let input = modal.read(cx).base_url_input.clone();
            input.update(cx, |inp, cx| {
                gpui::EntityInputHandler::replace_text_in_range(inp, None, "/custom", window, cx);
            });
        });
        assert!(bridge.read_with(&vcx, |b, _| b.provider_feedback.is_none()));
    }

    #[gpui::test]
    async fn settings_providers_shows_all_coding_planes_and_updates_settles_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(640.0), px(520.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings_for_plane(PlaneId::antigravity_acp(), cx);
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        for expected in [
            "providers.coding_planes_section",
            "providers.plane.antigravity",
            "providers.plane.claude_agent",
            "providers.plane.codex",
            "providers.plane.gemini_cli",
            "providers.status_card",
            "providers.presets_section",
        ] {
            assert!(
                cap.cards.iter().any(|(name, _)| name == expected),
                "missing expected settings card `{expected}`"
            );
        }
        assert!(modal.read_with(&vcx, |m, _| {
            m.is_plane_expanded(&PlaneId::antigravity_acp())
        }));

        // Switch to Updates tab and verify Coding Plane CLIs section + 0 idle animations at rest.
        bridge.update(&mut vcx, |b, cx| {
            b.open_settings(SettingsTab::Updates, cx);
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let upd_cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        for expected in [
            "updates.version_card",
            "updates.cli_section",
            "updates.cli.antigravity",
            "updates.cli.claude_agent",
            "updates.cli.codex",
            "updates.cli.gemini_cli",
        ] {
            assert!(
                upd_cap.cards.iter().any(|(name, _)| name == expected),
                "missing expected updates card `{expected}`"
            );
        }
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Coding Plane CLIs section must keep 0 idle animations at rest"
        );
    }

    #[gpui::test]
    async fn settings_providers_install_location_bar_states_and_zero_idle_at_narrow_width(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(520.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open narrow settings window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        // Set a custom install root and verify it persists and renders inside the Install Location bar.
        let custom_root = dir.path().join("skarn-tools");
        let custom_root_str = skarn_fs::display_path(&custom_root);
        bridge.update(&mut vcx, |b, cx| {
            b.save_plane_install_root(Some(custom_root_str.clone()), cx)
                .expect("save custom install root");
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_install_root().map(str::to_owned)),
            Some(custom_root_str)
        );

        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert!(
            cap.cards
                .iter()
                .any(|(name, _)| name == "providers.install_location_bar"),
            "missing Install Location bar probe card"
        );
        for (name, b) in &cap.cards {
            if name.starts_with("providers.") {
                assert!(
                    b.size.width > px(0.0),
                    "expected positive width for {name} at narrow viewport"
                );
            }
        }

        // Exercise Failed install state and ensure 0 idle animations at rest.
        let mut installs = BTreeMap::new();
        installs.insert(
            PlaneId::codex_app_server(),
            PlaneInstallState::Failed {
                error: "Node.js / npm is required to install Codex.".into(),
                output_snippet: Some("npm: command not found".into()),
            },
        );
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_installs_for_test(installs, cx);
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Coding Planes Install states must keep 0 idle animations at rest"
        );

        // Reset back to default install root.
        bridge.update(&mut vcx, |b, cx| {
            b.save_plane_install_root(None, cx)
                .expect("reset install root");
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_install_root().map(str::to_owned)),
            None
        );
    }

    #[gpui::test]
    async fn settings_ready_plane_exposes_reauth_and_refresh_and_modal_expands_on_desktop(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let fake_agy_path =
            skarn_fs::display_path(
                &dir.path()
                    .join(if cfg!(windows) { "agy.exe" } else { "agy" }),
            );
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(1280.0), px(800.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                            b.set_cached_planes_for_test(
                                vec![
                                    PlaneDescriptor::native_skarn(),
                                    PlaneDescriptor {
                                        id: PlaneId::antigravity_acp(),
                                        kind: PlaneKind::AntigravityAcp,
                                        display_name: "Antigravity".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: true,
                                        resolved_path: Some(fake_agy_path),
                                        auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                                        models: vec![skarn_protocol::PlaneModelOptionDto {
                                            id: "gemini-4-hydrogen-high".into(),
                                            display_name: "Gemini 4 Hydrogen".into(),
                                            description: None,
                                            base_id: Some("gemini-4-hydrogen".into()),
                                            effort: Some("high".into()),
                                            supported_efforts: Vec::new(),
                                            default_effort: None,
                                        }],
                                        account_label: Some(
                                            "alice@example.com (Google OAuth)".into(),
                                        ),
                                        slash_commands: Vec::new(),
                                    },
                                ],
                                cx,
                            );
                        });
                        cx.new(|cx| {
                            let mut view = SettingsModalView::new(b, cx);
                            view.expanded_planes.insert(PlaneId::antigravity_acp());
                            view
                        })
                    },
                )
            })
            .await
            .expect("open desktop settings window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        let body = cap.modal_body.expect("modal_body bounds");
        assert!(
            f32::from(body.size.width) >= 890.0 && f32::from(body.size.width) <= 901.0,
            "expected generous ~900px desktop Settings width, got {:?}",
            body.size.width
        );
        assert!(
            f32::from(body.size.height) >= 710.0 && f32::from(body.size.height) <= 721.0,
            "expected generous ~720px desktop Settings height, got {:?}",
            body.size.height
        );

        let reauth_btn = vcx
            .debug_bounds("settings-plane-reauth-antigravity_acp")
            .expect("expanded Ready Antigravity card must expose Switch account");
        let refresh_btn = vcx
            .debug_bounds("settings-plane-refresh-models-antigravity_acp")
            .expect("expanded Ready Antigravity card must expose Refresh models");
        let account_pill = vcx
            .debug_bounds("settings-plane-account-antigravity_acp")
            .expect("Ready Antigravity card must expose account_label");
        let isolated_note = vcx
            .debug_bounds("settings-plane-isolated-profile-note")
            .expect("Antigravity card must expose Isolated Skarn profile note");
        let uninstall_btn = vcx
            .debug_bounds("settings-plane-uninstall-antigravity_acp")
            .expect("installed plane must expose Uninstall button");
        assert!(f32::from(reauth_btn.size.width) > 0.0);
        assert!(f32::from(refresh_btn.size.width) > 0.0);
        assert!(f32::from(account_pill.size.width) > 0.0);
        assert!(f32::from(isolated_note.size.width) > 0.0);
        assert!(f32::from(uninstall_btn.size.width) > 0.0);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Ready expanded plane card must keep 0 idle animations at rest"
        );

        // Refreshing state activates spinner and status line, then settles cleanly back to 0 idle animations.
        let mut refreshing_map = BTreeMap::new();
        refreshing_map.insert(
            PlaneId::antigravity_acp(),
            PlaneUpdateInfoDto {
                plane_id: PlaneId::antigravity_acp(),
                installed_version: Some("1.6.4".into()),
                latest_version: Some("1.6.4".into()),
                state: PlaneUpdateState::UpToDate,
                can_self_update: true,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(60_000),
                auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                available_models: Vec::new(),
                account_label: Some("alice@example.com (Google OAuth)".into()),
                slash_commands: Vec::new(),
                models_refreshing: true,
                last_refresh_status: Some("Refreshing…".into()),
                login_flow: None,
            },
        );
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_some());
        assert!(bridge.read_with(&vcx, |b, _| {
            b.is_plane_models_refreshing(&PlaneId::antigravity_acp())
                && b.plane_refresh_status(&PlaneId::antigravity_acp()) == Some("Refreshing…")
        }));

        // Settling to timeout error keeps honest error feedback and 0 idle animations.
        let settled_timeout = refreshing_map.get_mut(&PlaneId::antigravity_acp()).unwrap();
        settled_timeout.models_refreshing = false;
        settled_timeout.last_refresh_status = Some("Model refresh timed out after 20s".into());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_some());
        assert!(bridge.read_with(&vcx, |b, _| {
            !b.is_plane_models_refreshing(&PlaneId::antigravity_acp())
                && b.plane_refresh_status(&PlaneId::antigravity_acp())
                    == Some("Model refresh timed out after 20s")
        }));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "timeout refresh status must return cleanly to 0 idle animations"
        );

        // Settling to Loaded 8 models on a silent background probe (no manual
        // refresh and no AuthRequired transition) must stay suppressed.
        let settled = refreshing_map.get_mut(&PlaneId::antigravity_acp()).unwrap();
        settled.models_refreshing = false;
        settled.last_refresh_status = Some("Loaded 8 models".into());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_none());
        assert!(bridge.read_with(&vcx, |b, _| {
            !b.is_plane_models_refreshing(&PlaneId::antigravity_acp())
                && b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .is_none()
        }));

        // Explicit manual refresh shows "Loaded 8 models" transiently, survives a
        // duplicate update event, obeys the generation guard, and auto-clears
        // after PLANE_REFRESH_SUCCESS_TTL with 0 idle animations.
        bridge.update(&mut vcx, |b, _| {
            b.mark_manual_model_refresh_for_test(PlaneId::antigravity_acp());
        });
        let settled_manual = refreshing_map.get_mut(&PlaneId::antigravity_acp()).unwrap();
        settled_manual.models_refreshing = false;
        settled_manual.last_refresh_status = Some("Loaded 8 models".into());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_some());
        assert!(bridge.read_with(&vcx, |b, _| {
            b.plane_refresh_status(&PlaneId::antigravity_acp()) == Some("Loaded 8 models")
        }));

        // Duplicate PlaneUpdatesChanged (e.g. version check completing) keeps it visible.
        vcx.background_executor
            .advance_clock(std::time::Duration::from_millis(1000));
        vcx.run_until_parked();
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map.clone(), cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| {
                b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .map(str::to_owned)
            }),
            Some("Loaded 8 models".into())
        );

        // Second manual refresh before the first timer expires replaces it with a new generation.
        vcx.background_executor
            .advance_clock(std::time::Duration::from_millis(1000));
        vcx.run_until_parked();
        bridge.update(&mut vcx, |b, _| {
            b.mark_manual_model_refresh_for_test(PlaneId::antigravity_acp());
        });
        refreshing_map
            .get_mut(&PlaneId::antigravity_acp())
            .unwrap()
            .last_refresh_status = Some("Loaded 9 models".into());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(refreshing_map, cx);
        });
        // Past the FIRST timer deadline (3.6s from first notice, 1.6s from second): still visible.
        vcx.background_executor
            .advance_clock(std::time::Duration::from_millis(1600));
        vcx.run_until_parked();
        assert_eq!(
            bridge.read_with(&vcx, |b, _| {
                b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .map(str::to_owned)
            }),
            Some("Loaded 9 models".into())
        );
        // Past the SECOND timer deadline: auto-cleared cleanly with 0 idle animations.
        vcx.background_executor
            .advance_clock(crate::runtime_bridge::PLANE_REFRESH_SUCCESS_TTL);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_none());
        assert!(bridge.read_with(&vcx, |b, _| {
            !b.is_plane_models_refreshing(&PlaneId::antigravity_acp())
                && b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .is_none()
        }));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "settled refresh status must return cleanly to 0 idle animations"
        );

        // Clicking Uninstall opens inline confirmation strip showing the exact target.
        let preview = bridge
            .read_with(&vcx, |b, _| {
                b.preview_plane_uninstall(&PlaneId::antigravity_acp())
            })
            .expect("preview uninstall");
        assert!(preview.contains(if cfg!(windows) { "agy.exe" } else { "agy" }));
        modal.update(&mut vcx, |m, cx| {
            m.confirm_uninstall_targets
                .insert(PlaneId::antigravity_acp(), Ok(preview));
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let strip = vcx
            .debug_bounds("settings-plane-uninstall-confirm-strip-antigravity_acp")
            .expect("inline Uninstall confirmation strip must render");
        assert!(f32::from(strip.size.width) > 0.0);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "inline Uninstall confirmation strip must keep 0 idle animations"
        );
    }

    #[gpui::test]
    async fn settings_antigravity_inline_login_states_dedup_clear_and_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let fake_agy_path =
            skarn_fs::display_path(
                &dir.path()
                    .join(if cfg!(windows) { "agy.exe" } else { "agy" }),
            );
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(960.0), px(720.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                            b.set_cached_planes_for_test(
                                vec![
                                    PlaneDescriptor::native_skarn(),
                                    PlaneDescriptor {
                                        id: PlaneId::antigravity_acp(),
                                        kind: PlaneKind::AntigravityAcp,
                                        display_name: "Antigravity".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: true,
                                        resolved_path: Some(fake_agy_path),
                                        auth_state: skarn_protocol::PlaneAuthState::AuthRequired,
                                        models: Vec::new(),
                                        account_label: None,
                                        slash_commands: Vec::new(),
                                    },
                                ],
                                cx,
                            );
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings login flow window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        let make_updates = |login_flow: Option<PlaneLoginFlowState>| {
            let mut map = BTreeMap::new();
            map.insert(
                PlaneId::antigravity_acp(),
                PlaneUpdateInfoDto {
                    plane_id: PlaneId::antigravity_acp(),
                    installed_version: Some("1.6.4".into()),
                    latest_version: Some("1.6.4".into()),
                    state: PlaneUpdateState::UpToDate,
                    can_self_update: true,
                    manual_command: None,
                    message: None,
                    checked_at_epoch_secs: Some(60_000),
                    auth_state: skarn_protocol::PlaneAuthState::AuthRequired,
                    available_models: Vec::new(),
                    account_label: None,
                    slash_commands: Vec::new(),
                    models_refreshing: false,
                    last_refresh_status: Some("Sign-in required".into()),
                    login_flow,
                },
            );
            map
        };

        // 1. Idle: no strip, 0 active animations, no browser URLs opened.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(make_updates(Some(PlaneLoginFlowState::Idle)), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("settings-agy-login-strip").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
        assert!(bridge.read_with(&vcx, |b, _| b.login_url_open_history.is_empty()));

        // 2. Starting: auto-expands Antigravity card, shows Starting strip & Cancel, keeps modal open.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::Starting {
                    message: "Opening Google sign-in…".into(),
                })),
                cx,
            );
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| b.settings_open));
        assert!(modal.read_with(&vcx, |m, _| {
            m.is_plane_expanded(&PlaneId::antigravity_acp())
        }));
        assert!(vcx.debug_bounds("settings-agy-login-starting").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-cancel-btn").is_some());
        assert!(bridge.read_with(&vcx, |b, _| b.login_url_open_history.is_empty()));

        // 3. AwaitingCode: opens browser URL once, stays deduped across re-renders & empty rejection.
        let url1 = "https://accounts.google.com/o/oauth2/auth?state=test-state-1".to_owned();
        let url2 = "https://accounts.google.com/o/oauth2/auth?state=test-state-2".to_owned();
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::AwaitingCode {
                    auth_url: url1.clone(),
                    message: "Paste the authorization code or callback URL from your browser."
                        .into(),
                })),
                cx,
            );
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| b.settings_open));
        assert!(vcx.debug_bounds("settings-agy-login-awaiting").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-open-btn").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-input-wrap").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-connect-btn").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-cancel-btn").is_some());
        assert!(vcx
            .debug_bounds("settings-agy-login-validation-error")
            .is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "AwaitingCode must keep 0 idle animations"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.clone()),
            vec![url1.clone()]
        );

        // Re-render does not duplicate browser open.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.len()),
            1
        );

        // Runtime rejecting empty input (same auth_url, updated error message) shows inline error
        // without opening another browser tab.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::AwaitingCode {
                    auth_url: url1.clone(),
                    message: "Paste the authorization code or callback URL first.".into(),
                })),
                cx,
            );
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("settings-agy-login-validation-error")
            .is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.len()),
            1
        );

        // New auth_url opens a new browser tab.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::AwaitingCode {
                    auth_url: url2.clone(),
                    message: "Paste the authorization code or callback URL from your browser."
                        .into(),
                })),
                cx,
            );
        });
        vcx.run_until_parked();
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.clone()),
            vec![url1.clone(), url2]
        );

        // Local empty submit sets inline validation error.
        modal.update(&mut vcx, |m, cx| {
            m.submit_antigravity_login_code(cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(modal.read_with(&vcx, |m, _| m.antigravity_login_validation_err.is_some()));
        assert!(vcx
            .debug_bounds("settings-agy-login-validation-error")
            .is_some());

        // Non-empty submit clears the input buffer immediately.
        modal.update(&mut vcx, |m, cx| {
            m.antigravity_login_code_input
                .update(cx, |inp, cx| inp.set_value("synthetic-code-123", cx));
            m.antigravity_login_code_empty = false;
            m.submit_antigravity_login_code(cx);
        });
        assert!(modal.read_with(&vcx, |m, cx| {
            m.antigravity_login_code_input.read(cx).value().is_empty()
                && m.antigravity_login_code_empty
        }));

        // 4. Verifying: shows spinner strip, disables input/buttons (no live input wrap).
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::Verifying {
                    message: "Completing sign-in & loading models…".into(),
                })),
                cx,
            );
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("settings-agy-login-verifying").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-input-wrap").is_none());

        // 5. Failed: error strip with Try again + Dismiss, 0 active animations, dedup reset.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::Failed {
                    message: "Sign-in expired.".into(),
                })),
                cx,
            );
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("settings-agy-login-failed").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-retry-btn").is_some());
        assert!(vcx.debug_bounds("settings-agy-login-dismiss-btn").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Failed state must keep 0 idle animations"
        );
        assert!(bridge.read_with(&vcx, |b, _| b.opened_plane_login_urls.is_empty()));

        // Cancel clears input buffer and dedup map.
        modal.update(&mut vcx, |m, cx| {
            m.antigravity_login_code_input
                .update(cx, |inp, cx| inp.set_value("synthetic-draft-456", cx));
            m.antigravity_login_code_empty = false;
            m.cancel_antigravity_login(cx);
        });
        assert!(modal.read_with(&vcx, |m, cx| {
            m.antigravity_login_code_input.read(cx).value().is_empty()
                && m.antigravity_login_code_empty
        }));

        // Closing modal clears input buffer.
        modal.update(&mut vcx, |m, cx| {
            m.antigravity_login_code_input
                .update(cx, |inp, cx| inp.set_value("synthetic-draft-789", cx));
            m.antigravity_login_code_empty = false;
        });
        bridge.update(&mut vcx, |b, cx| {
            b.close_settings(cx);
        });
        vcx.run_until_parked();
        assert!(modal.read_with(&vcx, |m, cx| {
            m.antigravity_login_code_input.read(cx).value().is_empty()
                && m.antigravity_login_code_empty
        }));

        // After returning to Idle, reopening with url1 triggers a fresh browser open.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(make_updates(None), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("settings-agy-login-strip").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(
                make_updates(Some(PlaneLoginFlowState::AwaitingCode {
                    auth_url: url1.clone(),
                    message: "Paste the authorization code or callback URL from your browser."
                        .into(),
                })),
                cx,
            );
        });
        vcx.run_until_parked();
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.login_url_open_history.len()),
            3,
            "returning to Idle must reset auth_url dedup so a fresh login opens the browser again"
        );
    }

    fn captured_label<'a>(cap: &'a SettingsBoundsCapture, key: &str) -> Option<&'a str> {
        cap.labels
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[gpui::test]
    async fn settings_plane_auth_transition_renders_switch_account_in_both_header_and_drawer(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{
            CoreInstanceId, EventEnvelope, FrontendEvent, PlaneAuthState, PlaneModelOptionDto,
            PROTOCOL_VERSION,
        };
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let fake_agy_path =
            skarn_fs::display_path(
                &dir.path()
                    .join(if cfg!(windows) { "agy.exe" } else { "agy" }),
            );
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(960.0), px(720.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                            b.set_cached_planes_for_test(
                                vec![
                                    PlaneDescriptor::native_skarn(),
                                    PlaneDescriptor {
                                        id: PlaneId::antigravity_acp(),
                                        kind: PlaneKind::AntigravityAcp,
                                        display_name: "Antigravity".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: true,
                                        resolved_path: Some(fake_agy_path.clone()),
                                        auth_state: PlaneAuthState::AuthRequired,
                                        models: Vec::new(),
                                        account_label: None,
                                        slash_commands: Vec::new(),
                                    },
                                ],
                                cx,
                            );
                            let mut installs = BTreeMap::new();
                            installs.insert(
                                PlaneId::antigravity_acp(),
                                PlaneInstallState::Installed {
                                    resolved_path: fake_agy_path,
                                },
                            );
                            b.set_plane_installs_for_test(installs, cx);
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings auth transition window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        // Initially collapsed AuthRequired: amber "Sign-in required" + "Sign in" button.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert_eq!(
            captured_label(&cap, "settings-plane-badge-antigravity_acp"),
            Some("Sign-in required")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-login-antigravity_acp"),
            Some("Sign in")
        );
        assert!(captured_label(&cap, "settings-plane-account-antigravity_acp").is_none());

        // Emit real PlaneUpdatesChanged transitioning Antigravity to Authenticated.
        let mut updates = BTreeMap::new();
        updates.insert(
            PlaneId::antigravity_acp(),
            PlaneUpdateInfoDto {
                plane_id: PlaneId::antigravity_acp(),
                installed_version: Some("1.6.5".into()),
                latest_version: Some("1.6.5".into()),
                state: PlaneUpdateState::UpToDate,
                can_self_update: true,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(60_000),
                auth_state: PlaneAuthState::Authenticated,
                available_models: vec![PlaneModelOptionDto {
                    id: "gemini-4-helium-high".into(),
                    display_name: "Gemini 4 Helium".into(),
                    description: None,
                    base_id: Some("gemini-4-helium".into()),
                    effort: Some("high".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                }],
                account_label: Some("user@example.com (Google OAuth)".into()),
                slash_commands: Vec::new(),
                models_refreshing: false,
                last_refresh_status: Some("Loaded 1 models".into()),
                login_flow: Some(PlaneLoginFlowState::Idle),
            },
        );
        bridge.update(&mut vcx, |b, cx| {
            let changed = b.apply_runtime_events(
                vec![RuntimeEvent::Protocol {
                    envelope: EventEnvelope {
                        protocol_version: PROTOCOL_VERSION,
                        workspace_id: None,
                        core_instance_id: CoreInstanceId::new("core_settings_auth_test").unwrap(),
                        sequence: 1,
                        request_id: None,
                        session_id: None,
                        payload: FrontendEvent::PlaneUpdatesChanged { updates },
                    },
                }],
                cx,
            );
            if changed {
                cx.notify();
            }
        });

        // Collapsed card must now show "Ready", "Switch account", and muted account_label.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap_collapsed = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert_eq!(
            captured_label(&cap_collapsed, "settings-plane-badge-antigravity_acp"),
            Some("Ready")
        );
        assert_eq!(
            captured_label(&cap_collapsed, "settings-plane-login-antigravity_acp"),
            Some("Switch account")
        );
        assert_eq!(
            captured_label(&cap_collapsed, "settings-plane-account-antigravity_acp"),
            Some("user@example.com (Google OAuth)")
        );
        assert!(vcx
            .debug_bounds("settings-plane-login-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("settings-plane-account-antigravity_acp")
            .is_some());

        // Expanding ACCOUNT & MODELS must also render "Switch account" (never "Sign in" or "Sign in / Re-auth").
        modal.update(&mut vcx, |m, cx| {
            m.expanded_planes.insert(PlaneId::antigravity_acp());
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap_expanded = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert_eq!(
            captured_label(&cap_expanded, "settings-plane-login-antigravity_acp"),
            Some("Switch account")
        );
        assert_eq!(
            captured_label(&cap_expanded, "settings-plane-reauth-antigravity_acp"),
            Some("Switch account")
        );
        assert!(cap_expanded
            .labels
            .iter()
            .filter(|(k, _)| k.contains("antigravity_acp"))
            .all(|(_, v)| v != "Sign in" && v != "Sign in / Re-auth"));
        assert_eq!(
            captured_label(&cap_expanded, "settings-plane-account-antigravity_acp"),
            Some("user@example.com (Google OAuth)")
        );
        assert!(vcx
            .debug_bounds("settings-plane-reauth-antigravity_acp")
            .is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Authenticated plane card and drawer must keep 0 idle animations"
        );
        // Fresh AuthRequired -> Authenticated transition shows "Loaded 1 models" transiently
        // and auto-clears after PLANE_REFRESH_SUCCESS_TTL.
        assert_eq!(
            bridge.read_with(&vcx, |b, _| {
                b.plane_refresh_status(&PlaneId::antigravity_acp())
                    .map(str::to_owned)
            }),
            Some("Loaded 1 models".into())
        );
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_some());
        vcx.background_executor
            .advance_clock(crate::runtime_bridge::PLANE_REFRESH_SUCCESS_TTL);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| {
            b.plane_refresh_status(&PlaneId::antigravity_acp())
                .is_none()
        }));
        assert!(vcx
            .debug_bounds("settings-plane-refresh-status-antigravity_acp")
            .is_none());
    }

    #[gpui::test]
    async fn settings_plane_not_installed_and_auth_required_labels(cx: &mut gpui::TestAppContext) {
        use skarn_protocol::PlaneAuthState;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let fake_agy_path =
            skarn_fs::display_path(
                &dir.path()
                    .join(if cfg!(windows) { "agy.exe" } else { "agy" }),
            );
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(960.0), px(720.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Providers, cx);
                            b.set_cached_planes_for_test(
                                vec![
                                    PlaneDescriptor::native_skarn(),
                                    PlaneDescriptor {
                                        id: PlaneId::codex_app_server(),
                                        kind: PlaneKind::CodexAppServer,
                                        display_name: "Codex".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: false,
                                        resolved_path: None,
                                        auth_state: PlaneAuthState::NotInstalled,
                                        models: Vec::new(),
                                        account_label: None,
                                        slash_commands: Vec::new(),
                                    },
                                    PlaneDescriptor {
                                        id: PlaneId::antigravity_acp(),
                                        kind: PlaneKind::AntigravityAcp,
                                        display_name: "Antigravity".into(),
                                        capabilities: skarn_protocol::PlaneCapabilities::default(),
                                        available: true,
                                        resolved_path: Some(fake_agy_path),
                                        auth_state: PlaneAuthState::AuthRequired,
                                        models: Vec::new(),
                                        account_label: None,
                                        slash_commands: Vec::new(),
                                    },
                                ],
                                cx,
                            );
                        });
                        cx.new(|cx| {
                            let mut view = SettingsModalView::new(b, cx);
                            view.expanded_planes.insert(PlaneId::antigravity_acp());
                            view
                        })
                    },
                )
            })
            .await
            .expect("open settings labels window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());
        let theme = bridge.read_with(&vcx, |b, _| b.theme());

        // Check badge tones directly against theme amber / muted tokens.
        let (codex_merged, agy_merged) = bridge.read_with(&vcx, |b, _| {
            (
                b.merged_plane(&PlaneId::codex_app_server())
                    .expect("codex merged"),
                b.merged_plane(&PlaneId::antigravity_acp())
                    .expect("agy merged"),
            )
        });
        assert_eq!(
            plane_status_badge(
                &codex_merged,
                false,
                false,
                &PlaneLoginFlowState::Idle,
                theme
            ),
            ("Not installed", theme.surface_3, theme.ink_muted)
        );
        assert_eq!(
            plane_status_badge(&agy_merged, false, false, &PlaneLoginFlowState::Idle, theme),
            ("Sign-in required", theme.warn_well, theme.warn)
        );

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());

        // NotInstalled -> "Install" + "Configure" + "Not installed" badge, no login/reauth.
        assert_eq!(
            captured_label(&cap, "settings-plane-badge-codex_app_server"),
            Some("Not installed")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-install-codex_app_server"),
            Some("Install")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-toggle-codex_app_server"),
            Some("Configure")
        );
        assert!(vcx
            .debug_bounds("settings-plane-install-codex_app_server")
            .is_some());
        assert!(vcx
            .debug_bounds("settings-plane-login-codex_app_server")
            .is_none());

        // Installed + AuthRequired -> amber "Sign-in required" + "Sign in" in BOTH header and drawer.
        assert_eq!(
            captured_label(&cap, "settings-plane-badge-antigravity_acp"),
            Some("Sign-in required")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-login-antigravity_acp"),
            Some("Sign in")
        );
        assert_eq!(
            captured_label(&cap, "settings-plane-reauth-antigravity_acp"),
            Some("Sign in")
        );
        assert!(cap
            .labels
            .iter()
            .all(|(_, v)| v != "Sign in / Re-auth" && v != "Auth required"));
        assert!(vcx
            .debug_bounds("settings-plane-badge-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("settings-plane-login-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("settings-plane-reauth-antigravity_acp")
            .is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "NotInstalled and AuthRequired cards must keep 0 idle animations"
        );
    }

    #[gpui::test]
    async fn settings_workspace_startup_mode_segmented_control_persists(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path.clone(),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(960.0), px(720.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let b = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        b.update(cx, |b, cx| {
                            b.open_settings(SettingsTab::Workspace, cx);
                        });
                        cx.new(|cx| SettingsModalView::new(b, cx))
                    },
                )
            })
            .await
            .expect("open settings workspace window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");
        let bridge = modal.read_with(&vcx, |m, _| m.bridge.clone());

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let cap = modal.read_with(&vcx, |m, _| m.bounds_snapshot());
        assert_eq!(
            captured_label(&cap, "workspace.startup.agents"),
            Some("Agent only")
        );
        assert_eq!(
            captured_label(&cap, "workspace.startup.editor"),
            Some("Editor only")
        );
        assert_eq!(captured_label(&cap, "workspace.startup.both"), Some("Both"));
        assert!(vcx.debug_bounds("startup-mode-agents").is_some());
        assert!(vcx.debug_bounds("startup-mode-editor").is_some());
        assert!(vcx.debug_bounds("startup-mode-both").is_some());

        for (surface, expected_mode) in [
            (
                StartupSurface::Agents,
                skarn_protocol::StartupMode::AgentsStandalone,
            ),
            (
                StartupSurface::Editor,
                skarn_protocol::StartupMode::EditorOnly,
            ),
            (StartupSurface::Both, skarn_protocol::StartupMode::Both),
        ] {
            bridge.update(&mut vcx, |b, cx| {
                b.set_startup_surface(surface, cx);
            });
            vcx.run_until_parked();
            assert_eq!(
                bridge.read_with(&vcx, |b, _| b.preferred_startup_surface()),
                surface
            );
            let persisted =
                skarn_settings::Settings::load_from(&settings_path).expect("reload settings");
            assert_eq!(persisted.startup_mode, expected_mode);
        }

        // Re-check fresh boot honors saved StartupMode::EditorOnly with closed inline dock.
        let reloaded_rt = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        reloaded_rt
            .dispatch(skarn_protocol::RequestEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                request_id: skarn_protocol::RequestId::new("req-editor-only").unwrap(),
                core_instance_id: Some(reloaded_rt.core_instance_id()),
                workspace_id: None,
                session_id: None,
                payload: skarn_protocol::FrontendCommand::SetStartupMode {
                    mode: skarn_protocol::StartupMode::EditorOnly,
                },
            })
            .expect("persist EditorOnly");
        let fresh_bridge =
            vcx.update(|_, cx| cx.new(|cx| RuntimeBridge::with_runtime(reloaded_rt, false, cx)));
        assert_eq!(
            fresh_bridge.read_with(&vcx, |b, _| b.preferred_startup_surface()),
            StartupSurface::Editor
        );
        assert!(
            !fresh_bridge.read_with(&vcx, |b, _| b.editor_right_dock_open),
            "EditorOnly startup mode must open Editor window without the inline Agent dock"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "Workspace startup mode segmented control must keep 0 idle animations"
        );
    }
}
