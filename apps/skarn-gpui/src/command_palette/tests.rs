#[cfg(test)]
mod cases {
    use gpui::{px, AppContext, Context, Entity};

    use crate::runtime_bridge::RuntimeBridge;

    use super::super::{
        fuzzy_score, register_command_palette_keybindings, CommandPaletteModal, PaletteAction,
    };

    impl CommandPaletteModal {
        pub fn set_query_for_test(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
            let q = query.into();
            self.query = q.clone();
            self.selected_idx = 0;
            self.input.update(cx, |inp, cx| inp.set_value(q, cx));
            cx.notify();
        }
    }

    #[test]
    fn fuzzy_matcher_ranks_exact_and_prefix_above_subsequence() {
        let exact = fuzzy_score("theme", "theme").unwrap();
        let prefix = fuzzy_score("theme", "Theme: Basalt Dark").unwrap();
        let subseq = fuzzy_score("thm", "Theme: Cordierite Galaxy").unwrap();
        assert!(exact > prefix);
        assert!(prefix > subseq);
        assert!(fuzzy_score("zzz", "Theme: Basalt Dark").is_none());
    }

    #[gpui::test]
    async fn frame_timing_hud_toggles_cleanly_and_stays_hidden_by_default(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(800.0), px(600.0)),
        };
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_command_palette_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| CommandPaletteModal::new(bridge, false, None, cx))
                    },
                )
            })
            .await
            .expect("open command palette window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");

        // Hidden by default.
        assert!(
            !bridge.read_with(&vcx, |b, _| b.frame_timing_hud_visible),
            "frame timing HUD must default to hidden"
        );

        // Search and accept "Toggle Frame Timing HUD" -> enables HUD.
        vcx.update(|window, cx| {
            modal.update(cx, |m, cx| {
                m.set_query_for_test("Toggle Frame Timing HUD", cx);
                let items = m.filtered_items(cx);
                assert!(
                    items
                        .iter()
                        .any(|i| i.action == PaletteAction::ToggleFrameTimingHud),
                    "command palette must list Toggle Frame Timing HUD"
                );
                m.accept_selected(window, cx);
            });
        });
        assert!(
            bridge.read_with(&vcx, |b, _| b.frame_timing_hud_visible),
            "accepting Toggle Frame Timing HUD must turn HUD on"
        );

        // Accept again -> turns HUD back off.
        vcx.update(|window, cx| {
            modal.update(cx, |m, cx| {
                m.set_query_for_test("Toggle Frame Timing HUD", cx);
                m.accept_selected(window, cx);
            });
        });
        assert!(
            !bridge.read_with(&vcx, |b, _| b.frame_timing_hud_visible),
            "accepting Toggle Frame Timing HUD a second time must turn HUD off"
        );
    }
}
