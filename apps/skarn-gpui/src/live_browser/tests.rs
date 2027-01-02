#[cfg(test)]
mod cases {
    use gpui::AppContext;

    use super::super::*;

    impl LiveBrowserView {
        pub fn viewport(&self) -> BrowserViewport {
            self.viewport
        }

        pub fn blocked_reason(&self) -> Option<&str> {
            self.blocked_reason.as_deref()
        }
    }

    #[test]
    fn preview_url_guardrail_allows_loopback_and_blocks_remote_or_unsafe() {
        let ok_lh = validate_preview_url("http://localhost:5173/app").expect("localhost ok");
        assert_eq!(ok_lh.port, 5173);
        assert_eq!(ok_lh.origin, "http://localhost:5173");

        let ok_ip = validate_preview_url("http://127.0.0.1:3000").expect("127.0.0.1 ok");
        assert_eq!(ok_ip.port, 3000);
        assert_eq!(ok_ip.origin, "http://127.0.0.1:3000");

        let ok_v6 = validate_preview_url("http://[::1]:8080").expect("::1 ok");
        assert_eq!(ok_v6.port, 8080);

        assert!(validate_preview_url("https://example.com").is_err());
        assert!(validate_preview_url("http://evil.localhost.example.com:5173").is_err());
        assert!(validate_preview_url("file:///C:/Windows/win.ini").is_err());
        assert!(validate_preview_url("javascript:alert(1)").is_err());
        assert!(validate_preview_url("   ").is_err());
        assert!(validate_preview_url("http://user@localhost:8080/").is_err());
    }

    #[test]
    fn viewport_presets_enforce_tablet_and_mobile_geometry() {
        assert_eq!(BrowserViewport::Desktop.max_width_px(), None);
        assert_eq!(BrowserViewport::Tablet.max_width_px(), Some(768.0));
        assert_eq!(BrowserViewport::Mobile.max_width_px(), Some(390.0));

        let (x, y, w, h) = BrowserViewport::Tablet.compute_rect(1000.0, 600.0);
        assert_eq!((x, y, w, h), (116.0, 0.0, 768.0, 600.0));

        let (mx, my, mw, mh) = BrowserViewport::Mobile.compute_rect(1000.0, 600.0);
        assert_eq!((mx, my, mw, mh), (305.0, 0.0, 390.0, 600.0));
    }

    #[test]
    fn formats_console_context_for_agent_composer() {
        let formatted = format_console_context(
            "http://localhost:5173",
            &[ConsoleEntry {
                level: "error".into(),
                message: "TypeError: undefined is not a function".into(),
            }],
        );
        assert!(formatted.contains("http://localhost:5173"));
        assert!(formatted.contains("**[error]** TypeError: undefined is not a function"));
    }

    #[gpui::test]
    async fn live_browser_enforces_guardrail_and_lazy_lifecycle_headlessly(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| LiveBrowserView::new(bridge, cx))
                })
            })
            .await
            .expect("open live browser test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut vcx).expect("live browser root");

        // Lazy invariant: zero WebView2 controller created and no cold auto-navigation.
        assert!(!view.read_with(&vcx, |v, _| v.has_live_host()));
        assert_eq!(view.read_with(&vcx, |v, _| v.active_port), None);
        assert!(view.read_with(&vcx, |v, _| v.current_url.is_empty()));
        assert_eq!(
            view.read_with(&vcx, |v, _| v.viewport()),
            BrowserViewport::Desktop
        );

        // Switch viewport presets.
        view.update(&mut vcx, |v, cx| {
            v.set_viewport(BrowserViewport::Tablet, cx);
        });
        assert_eq!(
            view.read_with(&vcx, |v, _| v.viewport()),
            BrowserViewport::Tablet
        );

        // Remote host is blocked by localhost guardrail.
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.navigate_to("https://example.com".to_string(), window, cx);
            });
        });
        assert!(view.read_with(&vcx, |v, _| v.blocked_reason().is_some()));

        // Localhost clears the guardrail error.
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.navigate_to("http://127.0.0.1:4173".to_string(), window, cx);
            });
        });
        assert!(view.read_with(&vcx, |v, _| v.blocked_reason().is_none()));
        assert_eq!(view.read_with(&vcx, |v, _| v.active_port), Some(4173));
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.navigate_to("https://example.invalid".into(), window, cx);
                assert!(v.blocked_reason().is_some());
                assert_eq!(v.active_port, None);
            });
        });
    }

    #[test]
    fn live_browser_non_windows_fallback_validates_localhost_without_jargon() {
        let forbidden = ["webview2", "gpui", "not implemented", "wry"];
        for copy in [
            LIVE_BROWSER_EXTERNAL_TITLE,
            LIVE_BROWSER_EXTERNAL_READY_TITLE,
            LIVE_BROWSER_EXTERNAL_EMPTY_DESC,
            LIVE_BROWSER_EXTERNAL_READY_DESC,
            LIVE_BROWSER_OPEN_EXTERNAL_LABEL,
            LIVE_BROWSER_COPY_URL_LABEL,
        ] {
            let lower = copy.to_ascii_lowercase();
            for term in forbidden {
                assert!(
                    !lower.contains(term),
                    "fallback copy must not expose internal jargon {term:?}: {copy:?}"
                );
            }
        }
        assert!(validate_preview_url("http://localhost:5173").is_ok());
        assert!(validate_preview_url("http://127.0.0.1:8080/app").is_ok());
        assert!(validate_preview_url("http://[::1]:3000").is_ok());
        assert!(validate_preview_url("https://example.com").is_err());
        assert!(validate_preview_url("file:///etc/passwd").is_err());
        assert!(validate_preview_url("javascript:alert(1)").is_err());
    }

    #[test]
    fn live_browser_cold_state_disables_controls_and_avoids_green_isolated_pill() {
        let prod = [
            include_str!("mod.rs"),
            include_str!("host.rs"),
            include_str!("render.rs"),
        ]
        .join("\n");
        assert!(
            !prod.contains(r#"unwrap_or_else(|| "isolated""#),
            "cold live_browser must not claim isolated active state before a host/port exists"
        );
        assert!(prod.contains("if is_live { t.ok_well } else { t.elevated }"));
        assert!(prod.contains("if is_live { t.ok } else { t.ink_muted }"));
        assert!(prod.contains("!is_live && !has_console"));
    }

    #[cfg(windows)]
    #[test]
    fn wry_dependency_is_linked_without_instantiating_webview() {
        // Keeps the lazy-init test guard strict (zero WebView2 runtime spawn)
        // while referencing the Windows-only wry crate in the test target.
        assert!(std::any::type_name::<wry::WebView>().contains("WebView"));
    }
}
