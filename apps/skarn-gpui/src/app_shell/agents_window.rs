use std::sync::Arc;

use gpui::{
    div, prelude::*, px, App, Context, CursorStyle, Entity, ExternalPaths, FocusHandle, Focusable,
    MouseButton, MouseMoveEvent, MouseUpEvent, Render, Window,
};
use skarn_runtime::AppSurface;

use super::keybindings::{
    CloseSettings, CycleViewMode, NewSession, OpenCommandPalette, OpenFolder, OpenQuickOpen,
    OpenSettings, OpenTranscriptSearch, ToggleInspector, ToggleInspectorTerminal, ToggleSidebar,
    ToggleWorkModeGlobal,
};
use crate::command_palette::{self, CommandPaletteModal};
use crate::composer::ComposerView;
use crate::decisions_pane::DecisionsPaneView;
use crate::explorer_pane;
use crate::git_pane::GitPaneView;
use crate::inspector_pane::InspectorPaneView;
use crate::runtime_bridge::{self, RuntimeBridge, SettingsTab};
use crate::settings_modal::SettingsModalView;
use crate::sidebar::SidebarView;
use crate::terminal_pane::TerminalPaneView;
use crate::theme::{self, FONT_UI, SPACE_2, SPACE_3};
use crate::toasts::render_toast_stack;
use crate::transcript::{self, TranscriptView};
use crate::ui::motion::{FrameTickClock, SpringConfig, SpringValue};
use crate::ui::{self, CalloutTone, StudioButton, StudioCallout, StudioIcon};
use crate::workflows_pane::WorkflowsPaneView;

pub struct AgentsWindow {
    pub bridge: Entity<RuntimeBridge>,
    titlebar: Entity<crate::titlebar::TitlebarView>,
    sidebar: Entity<SidebarView>,
    pub(crate) transcript: Entity<TranscriptView>,
    pub(super) composer: Entity<ComposerView>,
    pub(super) inspector_pane: Entity<InspectorPaneView>,
    terminal_pane: Entity<TerminalPaneView>,
    pub(super) settings_modal: Entity<SettingsModalView>,
    quick_open: Entity<explorer_pane::QuickOpenModal>,
    pub(super) command_palette: Entity<CommandPaletteModal>,
    was_settings_open: bool,
    last_observer_key: u64,
    pub(super) sidebar_width_spring: SpringValue,
    sidebar_spring_initialized: bool,
    pub(super) inspector_width_spring: SpringValue,
    inspector_spring_initialized: bool,
    last_inspector_inner_w: f32,
    shell_motion_clock: FrameTickClock,
    startup_intro_active: bool,
    startup_intro_started_at: Option<std::time::Instant>,
    pub(super) focus_handle: FocusHandle,
}

impl AgentsWindow {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_with_startup_intro(bridge, false, cx)
    }

    pub fn new_with_startup_intro(
        bridge: Entity<RuntimeBridge>,
        show_intro: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        bridge.read(cx).record_surface_focus(AppSurface::Agents);
        let titlebar = cx.new(|cx| crate::titlebar::TitlebarView::new(bridge.clone(), cx));
        let sidebar = cx.new(|cx| SidebarView::new(bridge.clone(), cx));
        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
        let composer_for_search = composer.downgrade();
        let on_search_dismiss: transcript::SearchDismissCallback = Arc::new(move |window, cx| {
            let _ = composer_for_search.update(cx, |c, cx| c.focus(window, cx));
        });
        let transcript = cx.new(|cx| {
            TranscriptView::new_with_options(bridge.clone(), false, Some(on_search_dismiss), cx)
        });
        let composer_for_palette = composer.downgrade();
        let on_palette_dismiss: command_palette::PaletteDismissCallback =
            Arc::new(move |window, cx| {
                let _ = composer_for_palette.update(cx, |c, cx| c.focus(window, cx));
            });
        let command_palette = cx.new(|cx| {
            CommandPaletteModal::new(bridge.clone(), false, Some(on_palette_dismiss), cx)
        });
        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
        let terminal_pane =
            cx.new(|cx| TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true));
        let decisions_pane =
            cx.new(|cx| DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true));
        let workflows_pane =
            cx.new(|cx| WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true));
        let inspector_pane = cx.new(|cx| {
            InspectorPaneView::new(
                bridge.clone(),
                git_pane.clone(),
                terminal_pane.clone(),
                decisions_pane.clone(),
                workflows_pane.clone(),
                cx,
            )
        });
        let quick_open =
            cx.new(|cx| explorer_pane::QuickOpenModal::new_inline_preview(bridge.clone(), cx));
        let settings_modal = cx.new(|cx| SettingsModalView::new(bridge.clone(), cx));

        let initial_observer_key = bridge.read(cx).agents_window_observer_key();
        let (initial_sidebar_open, initial_inspector_open, initial_inspector_w) = bridge
            .read_with(cx, |b, _| {
                (b.sidebar_open, b.inspector_open, b.inspector_width_px)
            });
        cx.observe(&bridge, |this, bridge, cx| {
            let (key, settings_open) =
                bridge.read_with(cx, |b, _| (b.agents_window_observer_key(), b.settings_open));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if settings_open {
                this.settings_modal
                    .update(cx, |m, cx| m.sync_from_runtime(cx));
            }
            cx.notify();
        })
        .detach();

        let view = Self {
            bridge,
            titlebar,
            sidebar,
            transcript,
            composer,
            inspector_pane,
            terminal_pane,
            settings_modal,
            quick_open,
            command_palette,
            was_settings_open: false,
            last_observer_key: initial_observer_key,
            sidebar_width_spring: SpringValue::new(
                if initial_sidebar_open {
                    theme::SIDEBAR_WIDTH_PX
                } else {
                    0.0
                },
                SpringConfig::PANEL,
            ),
            sidebar_spring_initialized: false,
            inspector_width_spring: SpringValue::new(
                if initial_inspector_open {
                    initial_inspector_w
                } else {
                    0.0
                },
                SpringConfig::PANEL,
            ),
            inspector_spring_initialized: false,
            last_inspector_inner_w: initial_inspector_w.max(runtime_bridge::INSPECTOR_MIN_WIDTH_PX),
            shell_motion_clock: FrameTickClock::new(),
            startup_intro_active: show_intro && !cx.reduce_motion(),
            startup_intro_started_at: if show_intro && !cx.reduce_motion() {
                Some(std::time::Instant::now())
            } else {
                None
            },
            focus_handle: cx.focus_handle(),
        };

        view
    }

    fn on_new_session(&mut self, _: &NewSession, _window: &mut Window, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| b.new_session(cx));
    }

    fn on_open_folder(&mut self, _: &OpenFolder, _window: &mut Window, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| b.prompt_open_folder(cx));
    }

    fn on_toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_sidebar(cx));
    }

    fn on_toggle_inspector(
        &mut self,
        _: &ToggleInspector,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_inspector(cx));
    }

    fn on_toggle_inspector_terminal(
        &mut self,
        _: &ToggleInspectorTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge
            .update(cx, |b, cx| b.toggle_inspector_terminal(cx));
        let open_term = self.bridge.read_with(cx, |b, _| {
            b.inspector_open
                && !b.inspector_overview_mode
                && b.inspector_tab == runtime_bridge::InspectorTab::Terminal
        });
        if open_term {
            self.terminal_pane.update(cx, |t, cx| {
                t.ensure_initial_terminal(cx);
                t.focus(window, cx);
            });
        }
    }

    fn on_open_quick_open(
        &mut self,
        _: &OpenQuickOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_quick_open(cx));
        if self.bridge.read(cx).quick_open_visible {
            self.quick_open
                .update(cx, |q, cx| q.focus_input(window, cx));
        }
    }

    fn on_cycle_view_mode(
        &mut self,
        _: &CycleViewMode,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.cycle_view_mode(cx));
    }

    fn on_open_settings(&mut self, _: &OpenSettings, _window: &mut Window, cx: &mut Context<Self>) {
        self.bridge
            .update(cx, |b, cx| b.open_settings(SettingsTab::Providers, cx));
    }

    fn on_close_settings(
        &mut self,
        _: &CloseSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let closed_overlay = if self.bridge.read(cx).lightbox_image.is_some() {
            self.bridge.update(cx, |b, cx| b.close_lightbox(cx));
            true
        } else if self.bridge.update(cx, |b, cx| b.close_overview_popover(cx))
            || self.titlebar.update(cx, |tb, cx| tb.close_view_menu(cx))
            || self
                .sidebar
                .update(cx, |sb, cx| sb.close_workspace_menu(cx))
        {
            true
        } else if self.bridge.read(cx).command_palette_open {
            self.bridge.update(cx, |b, cx| b.close_command_palette(cx));
            true
        } else if self.bridge.read(cx).quick_open_visible {
            self.bridge.update(cx, |b, cx| b.close_quick_open(cx));
            true
        } else if self.bridge.read(cx).settings_open {
            self.bridge.update(cx, |b, cx| b.close_settings(cx));
            true
        } else if self.transcript.read(cx).is_search_open() {
            self.transcript
                .update(cx, |t, cx| t.close_search(window, cx));
            true
        } else {
            false
        };
        if closed_overlay {
            self.composer.update(cx, |c, cx| c.focus(window, cx));
        }
    }

    fn on_open_command_palette(
        &mut self,
        _: &OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_command_palette(cx));
        if self.bridge.read(cx).command_palette_open {
            self.command_palette
                .update(cx, |p, cx| p.focus_input(window, cx));
        } else {
            self.composer.update(cx, |c, cx| c.focus(window, cx));
        }
    }

    fn on_open_transcript_search(
        &mut self,
        _: &OpenTranscriptSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.transcript
            .update(cx, |t, cx| t.open_search(window, cx));
    }

    fn on_toggle_work_mode_global(
        &mut self,
        _: &ToggleWorkModeGlobal,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_work_mode(cx));
    }
}

impl Focusable for AgentsWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AgentsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::Main);
        let win_active = window.is_window_active();
        if self.bridge.read(cx).window_focused != win_active {
            self.bridge
                .update(cx, |b, _| b.set_window_focused(win_active));
        }

        let viewport_w = f32::from(window.viewport_size().width);
        if self.bridge.read(cx).auto_surface_inspector_pending {
            self.bridge.update(cx, |b, _| {
                let _ = b.maybe_auto_surface_inspector(viewport_w);
            });
        }
        if self.bridge.read(cx).pending_terminal_focus {
            self.bridge.update(cx, |b, _| {
                b.pending_terminal_focus = false;
            });
            self.terminal_pane.update(cx, |t, cx| {
                t.ensure_initial_terminal(cx);
                t.focus(window, cx);
            });
        }

        let (
            t,
            sidebar_open,
            inspector_open,
            inspector_overview_mode,
            overview_popover_open,
            inspector_expanded,
            inspector_resizing,
            target_inspector_open_w,
            settings_open,
            quick_open_visible,
            command_palette_open,
            frame_hud_visible,
            telemetry,
            last_error,
            toast_items,
            lightbox_image,
        ) = self.bridge.read_with(cx, |b, _| {
            (
                b.theme(),
                b.sidebar_open,
                b.inspector_open,
                b.inspector_overview_mode,
                b.overview_popover_open,
                b.inspector_expanded,
                b.inspector_resizing,
                b.effective_inspector_width(viewport_w),
                b.settings_open,
                b.quick_open_visible,
                b.command_palette_open,
                b.frame_timing_hud_visible,
                b.frame_telemetry.clone(),
                b.last_error.clone(),
                b.toasts.items().to_vec(),
                b.lightbox_image.clone(),
            )
        });
        let reduce_motion = cx.reduce_motion();
        let target_sidebar_w = if sidebar_open {
            theme::SIDEBAR_WIDTH_PX
        } else {
            0.0
        };
        if !self.sidebar_spring_initialized || reduce_motion {
            self.sidebar_width_spring.snap_to(target_sidebar_w);
            self.sidebar_spring_initialized = true;
        } else {
            self.sidebar_width_spring
                .set_target(target_sidebar_w, false);
        }
        if inspector_open {
            self.last_inspector_inner_w =
                target_inspector_open_w.max(runtime_bridge::INSPECTOR_MIN_WIDTH_PX);
        }
        let target_inspector_w = if inspector_open {
            target_inspector_open_w
        } else {
            0.0
        };
        if !self.inspector_spring_initialized || inspector_resizing || reduce_motion {
            self.inspector_width_spring.snap_to(target_inspector_w);
            self.inspector_spring_initialized = true;
        } else {
            self.inspector_width_spring
                .set_target(target_inspector_w, false);
        }
        let shell_dt = self.shell_motion_clock.tick(cx.background_executor());
        let sidebar_anim_active = if shell_dt > 0.0 {
            self.sidebar_width_spring.step_dt(shell_dt)
        } else {
            !self.sidebar_width_spring.is_settled()
        };
        let inspector_anim_active = if shell_dt > 0.0 {
            self.inspector_width_spring.step_dt(shell_dt)
        } else {
            !self.inspector_width_spring.is_settled()
        };
        let sidebar_display_w = self
            .sidebar_width_spring
            .value
            .clamp(0.0, theme::SIDEBAR_WIDTH_PX);
        let show_sidebar = sidebar_open || sidebar_display_w > 0.5;
        let live_sidebar_w = if show_sidebar { sidebar_display_w } else { 0.0 };
        self.bridge
            .read(cx)
            .set_live_sidebar_width_px(live_sidebar_w);
        self.sidebar.update(cx, |s, _| {
            s.set_animated_width(if sidebar_anim_active || !sidebar_open {
                Some(sidebar_display_w)
            } else {
                None
            });
        });

        // Guarantee the 480px center transcript readability floor even mid-transition
        // while the sidebar is auto-collapsing.
        let inspector_display_w = if inspector_resizing || reduce_motion {
            target_inspector_w
        } else if inspector_open && inspector_expanded && viewport_w > 0.0 {
            let live_max = (viewport_w - live_sidebar_w - runtime_bridge::TRANSCRIPT_MIN_WIDTH_PX)
                .max(runtime_bridge::INSPECTOR_MIN_WIDTH_PX);
            self.inspector_width_spring.value.max(0.0).min(live_max)
        } else {
            self.inspector_width_spring.value.max(0.0)
        };
        let show_inspector = inspector_open
            || inspector_display_w > 0.5
            || !self.inspector_width_spring.is_settled();
        let inspector_inner_pin_w = if inspector_resizing || reduce_motion {
            target_inspector_open_w.max(runtime_bridge::INSPECTOR_MIN_WIDTH_PX)
        } else {
            self.last_inspector_inner_w
                .max(runtime_bridge::INSPECTOR_MIN_WIDTH_PX)
        };
        self.inspector_pane.update(cx, |p, _| {
            p.set_animated_clip(if show_inspector {
                Some((inspector_display_w, inspector_inner_pin_w))
            } else {
                None
            });
        });
        let agent_pane_w = (viewport_w - live_sidebar_w - inspector_display_w).max(0.0);
        let show_floating_overview = runtime_bridge::should_show_floating_overview(
            overview_popover_open,
            inspector_open,
            inspector_overview_mode,
            agent_pane_w,
        );
        let floating_overview_el = show_floating_overview.then(|| {
            self.render_floating_overview_popover(t, reduce_motion, agent_pane_w, window, cx)
        });
        if !show_inspector {
            telemetry.set_inspector_active(0);
        }
        telemetry.set_shell_active(
            usize::from(sidebar_anim_active) + usize::from(inspector_anim_active),
        );
        if sidebar_anim_active || inspector_anim_active {
            window.request_animation_frame();
        } else {
            self.shell_motion_clock.reset();
        }
        let frame_hud_el = frame_hud_visible
            .then(|| super::agents_overlays::render_frame_timing_hud(&telemetry, t));
        if self.was_settings_open && !settings_open {
            self.composer.update(cx, |c, cx| c.focus(window, cx));
        }
        self.was_settings_open = settings_open;
        let bridge_dismiss = self.bridge.clone();
        let bridge_hover = self.bridge.clone();
        let toast_layer = render_toast_stack(
            &toast_items,
            t,
            move |id, _, cx| {
                bridge_dismiss.update(cx, |b, cx| b.dismiss_toast(id, cx));
            },
            move |id, hovered, _, cx| {
                bridge_hover.update(cx, |b, cx| b.hover_toast(id, hovered, cx));
            },
        );

        div()
            .id("skarn-agents-root")
            .key_context("AgentsWorkspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_new_session))
            .on_action(cx.listener(Self::on_open_folder))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_inspector))
            .on_action(cx.listener(Self::on_toggle_inspector_terminal))
            .on_action(cx.listener(Self::on_cycle_view_mode))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_close_settings))
            .on_action(cx.listener(Self::on_open_quick_open))
            .on_action(cx.listener(Self::on_open_command_palette))
            .on_action(cx.listener(Self::on_open_transcript_search))
            .on_action(cx.listener(Self::on_toggle_work_mode_global))
            .relative()
            .size_full()
            .bg(t.ground)
            .text_color(t.ink_primary)
            .font_family(FONT_UI)
            .flex()
            .flex_col()
            .overflow_hidden()
            .when(inspector_resizing, |el| {
                el.cursor(CursorStyle::ResizeLeftRight)
            })
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    let vp_w = f32::from(window.viewport_size().width);
                    let cur_x = f32::from(ev.position.x);
                    this.bridge
                        .update(cx, |b, cx| b.update_inspector_resize(cur_x, vp_w, cx));
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.bridge.update(cx, |b, cx| b.end_inspector_resize(cx));
                }),
            )
            .child(self.titlebar.clone())
            .when_some(last_error, |el, err| {
                let bridge_clear = self.bridge.clone();
                el.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .child(StudioCallout::render(
                            t,
                            CalloutTone::Error,
                            err,
                            None,
                            Some(
                                StudioButton::icon_only(
                                    "agents-error-banner-dismiss",
                                    t,
                                    StudioIcon::Close,
                                    22.0,
                                    t.err,
                                    t.tint_err,
                                )
                                .tooltip(ui::studio_tooltip(t, "Dismiss error"))
                                .on_click(move |_, _, cx| {
                                    bridge_clear.update(cx, |b, cx| b.clear_last_error(cx));
                                })
                                .into_any_element(),
                            ),
                        )),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .when(show_sidebar, |row| row.child(self.sidebar.clone()))
                    .child(
                        div()
                            .id("agents-chat-drop-surface")
                            .debug_selector(|| "agents-chat-drop-surface".to_string())
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                                style.border_1().border_color(t.pyrite)
                            })
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                                let dropped = paths.0.to_vec();
                                this.composer
                                    .update(cx, |c, cx| c.attach_paths(dropped, cx));
                            }))
                            .child(self.transcript.clone())
                            .child(self.composer.clone())
                            .when_some(floating_overview_el, |pane, ov| pane.child(ov)),
                    )
                    .when(show_inspector, |row| row.child(self.inspector_pane.clone())),
            )
            .when(settings_open, |root| {
                root.child(self.settings_modal.clone())
            })
            .when_some(lightbox_image, |root, data| {
                root.child(self.render_lightbox_overlay(data, t, cx))
            })
            .when(quick_open_visible, |root| {
                root.child(self.quick_open.clone())
            })
            .when(command_palette_open, |root| {
                root.child(self.command_palette.clone())
            })
            .when_some(toast_layer, |root, el| root.child(el))
            .when_some(frame_hud_el, |root, el| root.child(el))
            .when(self.startup_intro_active, |root| {
                let elapsed = self
                    .startup_intro_started_at
                    .map(|started| started.elapsed().as_secs_f32())
                    .unwrap_or(0.0);

                if elapsed >= 6.2 {
                    self.startup_intro_active = false;
                    self.startup_intro_started_at = None;
                    root
                } else {
                    root.child(crate::ui::startup_intro::StartupIntro::render(
                        elapsed / 6.2,
                        false,
                    ))
                }
            })
    }
}
