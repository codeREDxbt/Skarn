#[cfg(test)]
pub(in crate::ui::primitives) mod cases {
    use gpui::{
        canvas, div, point, prelude::*, px, size, AnyElement, Bounds, Context, Pixels, Render,
        Rgba, SharedString, Window,
    };

    use crate::theme::{StudioTheme, ThemeVariant, SPACE_1, SPACE_2};
    use crate::ui::icons::StudioIcon;

    use super::super::monolith::{cleavage_shear_factor, monolith_palette, shear_travel_px};
    use super::super::{
        register_input_keybindings, ButtonVariant, CalloutTone, InputHome, MonolithIndicator,
        MonolithState, StudioButton, StudioCallout, StudioPopover, StudioTextInput,
        StudioToggleRow,
    };

    #[derive(Clone, Debug, Default)]
    pub(crate) struct RowBoundsSnapshot {
        pub label: String,
        pub card: Option<Bounds<Pixels>>,
        pub text_col: Option<Bounds<Pixels>>,
        pub action: Option<Bounds<Pixels>>,
    }

    thread_local! {
        static TEST_ROW_BOUNDS: std::cell::RefCell<Option<Vec<RowBoundsSnapshot>>> =
            const { std::cell::RefCell::new(None) };
    }

    pub(crate) fn begin_row_bounds_capture() {
        TEST_ROW_BOUNDS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
    }

    pub(crate) fn take_row_bounds_capture() -> Vec<RowBoundsSnapshot> {
        TEST_ROW_BOUNDS.with(|slot| slot.borrow_mut().take().unwrap_or_default())
    }

    pub(in crate::ui::primitives) fn alloc_row_probe(label: impl Into<String>) -> Option<usize> {
        TEST_ROW_BOUNDS.with(|slot| {
            let mut guard = slot.borrow_mut();
            let list = guard.as_mut()?;
            let idx = list.len();
            list.push(RowBoundsSnapshot {
                label: label.into(),
                ..Default::default()
            });
            Some(idx)
        })
    }

    pub(in crate::ui::primitives) fn record_row_probe(
        idx: usize,
        apply: impl FnOnce(&mut RowBoundsSnapshot, Bounds<Pixels>) + 'static,
    ) -> AnyElement {
        gpui::canvas(
            move |bounds, _, _| {
                TEST_ROW_BOUNDS.with(|slot| {
                    if let Some(list) = slot.borrow_mut().as_mut() {
                        if let Some(entry) = list.get_mut(idx) {
                            apply(entry, bounds);
                        }
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full()
        .into_any_element()
    }

    #[gpui::test]
    async fn studio_text_input_scrolls_horizontally_to_caret_and_clips(
        cx: &mut gpui::TestAppContext,
    ) {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(160.0), px(64.0)),
        };
        let window = cx
            .update(|cx| {
                register_input_keybindings(cx);
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            StudioTextInput::new(
                                "test-single-line",
                                "Type here",
                                StudioTheme::basalt_dark(),
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open input window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let input = window.root(&mut vcx).expect("input root");
        let long_token = "x".repeat(200);
        vcx.update(|window, cx| {
            input.update(cx, |s, cx| {
                s.set_value(long_token.clone(), cx);
                s.focus(window, cx);
            });
        });
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        input.read_with(&vcx, |s, _| {
            assert!(
                f32::from(s.scroll_x) > 0.0,
                "expected horizontal scroll-to-caret > 0 for 200-char token, got {:?}",
                s.scroll_x
            );
            let b = s.last_bounds.expect("input bounds");
            assert!(
                f32::from(b.size.width) <= 160.0,
                "input width overflowed viewport: {:?}",
                b.size.width
            );
            assert!(
                f32::from(b.size.height) <= 32.0,
                "single-line input wrapped vertically: {:?}",
                b.size.height
            );
        });

        // Moving caret to start resets horizontal scroll back to 0.
        vcx.update(|window, cx| {
            input.update(cx, |s, cx| s.home(&InputHome, window, cx));
        });
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        input.read_with(&vcx, |s, _| {
            assert!(
                f32::from(s.scroll_x) <= 0.5,
                "expected scroll_x near 0 after Home, got {:?}",
                s.scroll_x
            );
        });
    }

    #[test]
    fn cleavage_shear_cadence_and_travel_match_spec() {
        // Rest at start and end of cycle
        assert_eq!(cleavage_shear_factor(0.0), 0.0);
        assert_eq!(cleavage_shear_factor(0.72), 0.0);
        assert_eq!(cleavage_shear_factor(0.95), 0.0);

        // Ease-out opening strictly increasing over 0.00..0.28
        let f_mid_open = cleavage_shear_factor(0.14);
        assert!(f_mid_open > 0.5 && f_mid_open < 1.0, "got {f_mid_open}");

        // Crisp mechanical hold over 0.28..0.45
        assert_eq!(cleavage_shear_factor(0.28), 1.0);
        assert_eq!(cleavage_shear_factor(0.36), 1.0);
        assert_eq!(cleavage_shear_factor(0.449), 1.0);

        // Weighted ease-in-out snap shut over 0.45..0.72
        let f_mid_close = cleavage_shear_factor(0.585);
        assert!((f_mid_close - 0.5).abs() < 0.02, "got {f_mid_close}");

        // Proportional travel matches 0.8px @ 16px and 1.5px @ 24-28px
        assert!((shear_travel_px(16.0) - 0.8).abs() < 1e-5);
        assert!((shear_travel_px(24.0) - 1.5).abs() < 1e-5);
        assert!((shear_travel_px(28.0) - 1.5).abs() < 1e-5);
        assert!(shear_travel_px(20.0) > 0.8 && shear_travel_px(20.0) < 1.5);
    }

    #[test]
    fn monolith_palette_maintains_contrast_across_all_mineral_themes() {
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            let working = monolith_palette(t, MonolithState::Working);
            let stopped = monolith_palette(t, MonolithState::Stopped);

            // Alabaster daylight includes a 1px hairline on the pale half.
            assert_eq!(
                working.right_hairline.is_some(),
                variant == ThemeVariant::AlabasterDaylight
            );
            // Non-working state renders a locked muted amber seam without lifting luminance.
            assert_eq!(stopped.seam_rest, stopped.seam_peak);
            assert!(stopped.seam_rest.a < working.seam_peak.a);

            // Pyrite seam reads clearly inside the dark cleavage channel.
            let seam_contrast = StudioTheme::contrast_ratio(
                RgbOpaque::opaque(working.seam_peak),
                working.channel_core,
            );
            assert!(
                seam_contrast >= 4.5,
                "{variant:?}: seam contrast {seam_contrast:.2} < 4.5"
            );
        }
    }

    struct RgbOpaque;
    impl RgbOpaque {
        fn opaque(c: Rgba) -> Rgba {
            Rgba { a: 1.0, ..c }
        }
    }

    #[gpui::test]
    async fn monolith_indicator_renders_across_sizes_themes_and_states(
        cx: &mut gpui::TestAppContext,
    ) {
        let viewport = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(320.0), px(220.0)),
        };

        for reduce_motion in [false, true] {
            let window = cx
                .update(move |cx| {
                    cx.set_reduce_motion(reduce_motion);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(viewport)),
                            ..Default::default()
                        },
                        move |_, cx| cx.new(move |_| MonolithHarness { reduce_motion }),
                    )
                })
                .await
                .expect("open monolith harness window");

            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            vcx.draw(point(px(0.0), px(0.0)), viewport.size, |_, _| div());

            let bounds =
                MONOLITH_TEST_BOUNDS.with(|slot| slot.borrow_mut().take().unwrap_or_default());
            assert_eq!(
                bounds.len(),
                ThemeVariant::ALL.len() * 2 * 4,
                "expected bounds for every theme x size x state combination (reduce_motion={reduce_motion})"
            );
            for (label, b, expected_px) in bounds {
                assert!(
                    (f32::from(b.size.width) - expected_px).abs() <= 0.5,
                    "{label}: width {:?} overflowed expected {expected_px}",
                    b.size.width
                );
                assert!(
                    (f32::from(b.size.height) - expected_px).abs() <= 0.5,
                    "{label}: height {:?} overflowed expected {expected_px}",
                    b.size.height
                );
            }
        }
    }

    #[test]
    fn reduce_motion_suppresses_monolith_popover_and_todo_pulse_animations() {
        assert!(MonolithIndicator::is_animating(
            MonolithState::Working,
            false
        ));
        assert!(!MonolithIndicator::is_animating(
            MonolithState::Working,
            true
        ));
        assert!(!MonolithIndicator::is_animating(
            MonolithState::Paused,
            false
        ));
        assert!(!MonolithIndicator::is_animating(
            MonolithState::Stopped,
            false
        ));
        assert!(!MonolithIndicator::is_animating(
            MonolithState::Failed,
            false
        ));

        assert!(StudioPopover::should_animate(false));
        assert!(!StudioPopover::should_animate(true));

        let telemetry = crate::ui::motion::FrameTelemetry::new();
        assert_eq!(telemetry.active_animations(), 0);
        let todo_active = crate::inspector_pane::todo_row_is_animating(
            skarn_protocol::TodoStatusDto::InProgress,
            true,
            true,
        );
        assert!(!todo_active);
        telemetry.set_todo_pulse_active(usize::from(todo_active));
        telemetry.set_inspector_active(usize::from(MonolithIndicator::is_animating(
            MonolithState::Working,
            true,
        )));
        telemetry.set_composer_active(usize::from(StudioPopover::should_animate(true)));
        assert_eq!(telemetry.active_animations(), 0);

        assert!(crate::inspector_pane::todo_row_is_animating(
            skarn_protocol::TodoStatusDto::InProgress,
            true,
            false,
        ));
        assert!(!crate::inspector_pane::todo_row_is_animating(
            skarn_protocol::TodoStatusDto::Completed,
            true,
            false,
        ));
    }

    #[gpui::test]
    async fn studio_callout_and_toggle_row_never_collapse_or_clip_at_narrow_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        let viewport = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(520.0), px(1600.0)),
        };
        let widths = [240.0_f32, 260.0, 280.0, 320.0, 360.0];
        let window = cx
            .update(move |cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(viewport)),
                        ..Default::default()
                    },
                    move |_, cx| cx.new(move |_| NarrowPrimitivesHarness { widths }),
                )
            })
            .await
            .expect("open narrow primitives harness window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        begin_row_bounds_capture();
        vcx.draw(point(px(0.0), px(0.0)), viewport.size, |_, _| div());
        let rows = take_row_bounds_capture();
        assert_eq!(
            rows.len(),
            widths.len() * 2,
            "expected StudioCallout + StudioToggleRow measurements for every width"
        );

        let eps = 0.5_f32;
        for (i, w) in widths.iter().copied().enumerate() {
            let callout = &rows[i * 2];
            let card = callout.card.expect("callout card bounds");
            let text_col = callout.text_col.expect("callout text_col bounds");
            let action = callout.action.expect("callout action bounds");
            assert!(
                f32::from(card.size.width) <= w + eps,
                "callout@{w}: card width {:?} overflowed container",
                card.size.width
            );
            assert!(
                f32::from(text_col.size.width) >= w - 72.0,
                "callout@{w}: text column crushed to {:?} (expected readable width >= {})",
                text_col.size.width,
                w - 72.0
            );
            assert!(
                f32::from(action.top()) >= f32::from(text_col.bottom()) - 1.0,
                "callout@{w}: expected action {:?} stacked below text_col {:?}",
                action,
                text_col
            );
            assert!(
                f32::from(card.bottom()) >= f32::from(action.bottom()) - eps
                    && f32::from(card.bottom()) >= f32::from(text_col.bottom()) - eps,
                "callout@{w}: vertical clip detected (card={card:?}, text={text_col:?}, action={action:?})"
            );

            let toggle = &rows[i * 2 + 1];
            let tcard = toggle.card.expect("toggle card bounds");
            let ttext = toggle.text_col.expect("toggle text_col bounds");
            let tact = toggle.action.expect("toggle action bounds");
            assert!(
                f32::from(tcard.size.width) <= w + eps,
                "toggle@{w}: card width {:?} overflowed container",
                tcard.size.width
            );
            assert!(
                f32::from(ttext.size.width) >= 136.0,
                "toggle@{w}: text column crushed to {:?}",
                ttext.size.width
            );
            let horiz_clear = f32::from(ttext.right()) <= f32::from(tact.left()) + eps;
            let vert_clear = f32::from(ttext.bottom()) <= f32::from(tact.top()) + eps;
            assert!(
                horiz_clear || vert_clear,
                "toggle@{w}: text_col {ttext:?} overlapped action {tact:?}"
            );
            assert!(
                f32::from(tcard.bottom()) >= f32::from(tact.bottom()) - eps
                    && f32::from(tcard.bottom()) >= f32::from(ttext.bottom()) - eps,
                "toggle@{w}: vertical clip detected (card={tcard:?}, text={ttext:?}, action={tact:?})"
            );
        }
    }

    struct NarrowPrimitivesHarness {
        widths: [f32; 5],
    }

    impl Render for NarrowPrimitivesHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let t = StudioTheme::basalt_dark();
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .children(self.widths.into_iter().map(|w| {
                    let wi = w as u32;
                    div()
                        .w(px(w))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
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
                                    SharedString::from(format!("narrow-open-{wi}")),
                                    "Open Folder…",
                                    t,
                                    ButtonVariant::Hairline,
                                    Some(StudioIcon::Folder),
                                    false,
                                )
                                .into_any_element(),
                            ),
                        ))
                        .child(StudioToggleRow::render(
                            t,
                            StudioIcon::Shield,
                            t.pyrite,
                            t.grid_minor,
                            "Check automatically on startup",
                            "Notify when a newer version is published on GitHub Releases.",
                            StudioButton::new(
                                SharedString::from(format!("narrow-toggle-{wi}")),
                                "Enabled",
                                t,
                                ButtonVariant::Accent,
                                None,
                                false,
                            )
                            .into_any_element(),
                        ))
                }))
        }
    }

    type MonolithBoundRecord = (String, Bounds<Pixels>, f32);

    thread_local! {
        static MONOLITH_TEST_BOUNDS: std::cell::RefCell<Option<Vec<MonolithBoundRecord>>> =
            const { std::cell::RefCell::new(None) };
    }

    struct MonolithHarness {
        reduce_motion: bool,
    }

    impl Render for MonolithHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            MONOLITH_TEST_BOUNDS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
            let states = [
                ("working", MonolithState::Working),
                ("paused", MonolithState::Paused),
                ("stopped", MonolithState::Stopped),
                ("failed", MonolithState::Failed),
            ];
            div().size_full().flex().flex_col().gap(px(4.0)).children(
                ThemeVariant::ALL.into_iter().map(|variant| {
                    let theme = variant.palette();
                    let rm = self.reduce_motion;
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .bg(theme.ground)
                        .children([16.0_f32, 24.0_f32].into_iter().flat_map(|sz| {
                            states.into_iter().map(move |(state_name, state)| {
                                let label = format!(
                                    "{}-{}-{state_name}-rm{rm}",
                                    variant.settings_key(),
                                    sz as u32
                                );
                                let probe_label = label.clone();
                                div()
                                    .relative()
                                    .w(px(sz))
                                    .h(px(sz))
                                    .flex_shrink_0()
                                    .child(MonolithIndicator::render(label, theme, sz, state, rm))
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                MONOLITH_TEST_BOUNDS.with(|slot| {
                                                    if let Some(list) = slot.borrow_mut().as_mut() {
                                                        list.push((
                                                            probe_label.clone(),
                                                            bounds,
                                                            sz,
                                                        ));
                                                    }
                                                });
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full(),
                                    )
                            })
                        }))
                }),
            )
        }
    }
}
