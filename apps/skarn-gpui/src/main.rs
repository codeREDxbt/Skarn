#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod code_editor;
mod composer;
mod decisions_pane;
mod diff_view;
mod editor_window;
mod explorer_pane;
mod git_pane;
mod live_browser;
mod markdown;
mod runtime_bridge;
mod settings_modal;
mod sidebar;
mod sound;
mod terminal_pane;
mod theme;
mod titlebar;
mod toasts;
mod transcript;
mod ui;
mod updates;
mod workflows_pane;

use std::sync::Arc;

use gpui::{
    actions, div, prelude::*, px, size, App, Bounds, Context, Entity, FocusHandle, Focusable,
    Global, KeyBinding, Render, TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions,
};
use gpui_platform::application;
use skarn_runtime::{AppSurface, SkarnRuntime};

use composer::ComposerView;
use decisions_pane::DecisionsPaneView;
use diff_view::{flatten_file_diff, parse_unified_diff, render_diff_panel};
use editor_window::EditorWindow;
use git_pane::GitPaneView;
use runtime_bridge::{BottomDockTab, RuntimeBridge, SettingsTab, StartupSurface};
use settings_modal::SettingsModalView;
use sidebar::SidebarView;
use terminal_pane::TerminalPaneView;
use theme::{StudioTheme, FONT_UI, RADIUS_SM};
use titlebar::TitlebarView;
use toasts::render_toast_stack;
use transcript::TranscriptView;
use ui::{
    icon, ButtonVariant, CalloutTone, StudioAssetSource, StudioButton, StudioCallout, StudioIcon,
};
use workflows_pane::WorkflowsPaneView;

/// Hoisted process-wide services owned by GPUI `Global` state (strict peer architecture).
/// Neither `AgentsWindow` nor `EditorWindow` owns the other or calls `cx.quit()`.
#[derive(Clone)]
pub struct AppServices {
    #[allow(dead_code)]
    pub runtime: Arc<SkarnRuntime>,
    pub bridge: Entity<RuntimeBridge>,
}

impl Global for AppServices {}

/// Single-process window registry tracking live typed peer handles.
/// Closing either window clears ONLY its own handle; the application exits only
/// when the last open window closes.
#[derive(Default)]
pub struct WindowRegistry {
    pub agents: Option<WindowHandle<AgentsWindow>>,
    pub editor: Option<WindowHandle<EditorWindow>>,
}

impl Global for WindowRegistry {}

pub fn init_app_globals(runtime: Arc<SkarnRuntime>, run_boot_probe: bool, cx: &mut App) {
    let rt_for_bridge = Arc::clone(&runtime);
    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(rt_for_bridge, run_boot_probe, cx));
    cx.set_global(AppServices { runtime, bridge });
    cx.set_global(WindowRegistry::default());
}

fn ensure_registry(cx: &mut App) {
    if cx.try_global::<WindowRegistry>().is_none() {
        cx.set_global(WindowRegistry::default());
    }
}

pub fn clear_agents_window_handle(cx: &mut App) {
    if cx.try_global::<WindowRegistry>().is_some() {
        cx.global_mut::<WindowRegistry>().agents = None;
    }
}

pub fn clear_editor_window_handle(cx: &mut App) {
    if cx.try_global::<WindowRegistry>().is_some() {
        cx.global_mut::<WindowRegistry>().editor = None;
    }
}

fn agents_window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1240.0), px(820.0)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Skarn Agents".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        window_min_size: Some(size(px(820.0), px(560.0))),
        app_id: Some("app.skarn.gpui".into()),
        ..Default::default()
    }
}

fn editor_window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1400.0), px(880.0)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Skarn Code Editor".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        window_min_size: Some(size(px(960.0), px(600.0))),
        app_id: Some("app.skarn.gpui.editor".into()),
        ..Default::default()
    }
}

/// Open (or focus if already open) the peer `AgentsWindow` inside the same OS process.
pub fn open_or_focus_agents_window(bridge: Entity<RuntimeBridge>, cx: &mut App) {
    ensure_registry(cx);
    if let Some(handle) = cx.global::<WindowRegistry>().agents {
        let focused = handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                bridge.read(cx).record_surface_focus(AppSurface::Agents);
            })
            .is_ok();
        if focused {
            return;
        }
        cx.global_mut::<WindowRegistry>().agents = None;
    }
    let options = agents_window_options(cx);
    let task = cx.open_window(options, move |window, cx| {
        let root = cx.new(|cx| AgentsWindow::new(bridge.clone(), cx));
        cx.observe_release(&root, |_, cx| clear_agents_window_handle(cx))
            .detach();
        let composer = root.read(cx).composer.clone();
        composer.update(cx, |c, cx| c.focus(window, cx));
        root
    });
    cx.spawn(async move |cx| {
        if let Ok(handle) = task.await {
            cx.update(|cx| {
                ensure_registry(cx);
                cx.global_mut::<WindowRegistry>().agents = Some(handle);
            });
        }
    })
    .detach();
}

/// Open (or focus if already open) the peer `EditorWindow` inside the same OS process.
pub fn open_or_focus_editor_window(bridge: Entity<RuntimeBridge>, cx: &mut App) {
    ensure_registry(cx);
    if let Some(handle) = cx.global::<WindowRegistry>().editor {
        let focused = handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                bridge.read(cx).record_surface_focus(AppSurface::Editor);
            })
            .is_ok();
        if focused {
            return;
        }
        cx.global_mut::<WindowRegistry>().editor = None;
    }
    let options = editor_window_options(cx);
    let task = cx.open_window(options, move |_, cx| {
        let root = cx.new(|cx| EditorWindow::new(bridge.clone(), cx));
        cx.observe_release(&root, |_, cx| clear_editor_window_handle(cx))
            .detach();
        root
    });
    cx.spawn(async move |cx| {
        if let Ok(handle) = task.await {
            cx.update(|cx| {
                ensure_registry(cx);
                cx.global_mut::<WindowRegistry>().editor = Some(handle);
            });
        }
    })
    .detach();
}

actions!(
    agents_workspace,
    [
        NewSession,
        ToggleSidebar,
        ToggleBottomDrawer,
        CycleViewMode,
        OpenSettings,
        CloseSettings
    ]
);

pub struct AgentsWindow {
    pub bridge: Entity<RuntimeBridge>,
    titlebar: Entity<TitlebarView>,
    sidebar: Entity<SidebarView>,
    transcript: Entity<TranscriptView>,
    composer: Entity<ComposerView>,
    git_pane: Entity<GitPaneView>,
    terminal_pane: Entity<TerminalPaneView>,
    decisions_pane: Entity<DecisionsPaneView>,
    workflows_pane: Entity<WorkflowsPaneView>,
    settings_modal: Entity<SettingsModalView>,
    focus_handle: FocusHandle,
}

impl AgentsWindow {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        bridge.read(cx).record_surface_focus(AppSurface::Agents);
        let titlebar = cx.new(|cx| TitlebarView::new(bridge.clone(), cx));
        let sidebar = cx.new(|cx| SidebarView::new(bridge.clone(), cx));
        let transcript = cx.new(|cx| TranscriptView::new(bridge.clone(), cx));
        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
        let terminal_pane = cx.new(|cx| TerminalPaneView::new(bridge.clone(), cx));
        let decisions_pane = cx.new(|cx| DecisionsPaneView::new(bridge.clone(), cx));
        let workflows_pane = cx.new(|cx| WorkflowsPaneView::new(bridge.clone(), false, cx));
        let settings_modal = cx.new(|cx| SettingsModalView::new(bridge.clone(), cx));

        cx.observe(&bridge, |this, bridge, cx| {
            if bridge.read(cx).settings_open {
                this.settings_modal
                    .update(cx, |m, cx| m.sync_from_runtime(cx));
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            titlebar,
            sidebar,
            transcript,
            composer,
            git_pane,
            terminal_pane,
            decisions_pane,
            workflows_pane,
            settings_modal,
            focus_handle: cx.focus_handle(),
        }
    }

    fn on_new_session(&mut self, _: &NewSession, _window: &mut Window, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| b.new_session(cx));
    }

    fn on_toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_sidebar(cx));
    }

    fn on_toggle_bottom_drawer(
        &mut self,
        _: &ToggleBottomDrawer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge
            .update(cx, |b, cx| b.toggle_agents_bottom_drawer(cx));
        let open_term = self.bridge.read_with(cx, |b, _| {
            b.agents_bottom_drawer_open && b.bottom_dock_tab == BottomDockTab::Terminal
        });
        if open_term {
            self.terminal_pane.update(cx, |t, cx| t.focus(window, cx));
        }
    }

    fn render_bottom_drawer(&mut self, t: StudioTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (active_tab, height_px) = self
            .bridge
            .read_with(cx, |b, _| (b.bottom_dock_tab, b.bottom_dock_height_px));
        let drawer_tab = |id: &'static str,
                          label: &'static str,
                          ic: StudioIcon,
                          tab: BottomDockTab,
                          cx: &mut Context<Self>| {
            let active = active_tab == tab;
            div()
                .id(id)
                .h(px(22.0))
                .px(px(8.0))
                .rounded(px(RADIUS_SM))
                .bg(if active { t.elevated } else { t.surface })
                .border_1()
                .border_color(if active { t.grid_minor } else { t.surface })
                .hover(|s| s.bg(t.surface_hover))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_size(px(11.0))
                .text_color(if active { t.ink_bright } else { t.ink_muted })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.bridge.update(cx, |b, cx| {
                        b.bottom_dock_tab = tab;
                        b.agents_bottom_drawer_open = true;
                        cx.notify();
                    });
                    if tab == BottomDockTab::Terminal {
                        this.terminal_pane.update(cx, |t, cx| t.focus(window, cx));
                    }
                }))
                .child(icon(ic, 11.5, if active { t.pyrite } else { t.ink_muted }))
                .child(label)
        };
        let term_btn = drawer_tab(
            "agents-drawer-terminal",
            "Terminal",
            StudioIcon::Terminal,
            BottomDockTab::Terminal,
            cx,
        );
        let dec_btn = drawer_tab(
            "agents-drawer-decisions",
            "Decisions",
            StudioIcon::Shield,
            BottomDockTab::Decisions,
            cx,
        );
        let wf_btn = drawer_tab(
            "agents-drawer-workflows",
            "Workflows",
            StudioIcon::Workflow,
            BottomDockTab::Workflows,
            cx,
        );

        div()
            .flex_shrink_0()
            .w_full()
            .h(px(height_px))
            .bg(t.surface)
            .border_t_1()
            .border_color(t.grid_major)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(30.0))
                    .px(px(8.0))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(term_btn)
                            .child(dec_btn)
                            .child(wf_btn),
                    )
                    .child(
                        StudioButton::icon_only(
                            "agents-drawer-close",
                            t,
                            StudioIcon::Close,
                            20.0,
                            t.ink_muted,
                            t.surface_hover,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge
                                .update(cx, |b, cx| b.toggle_agents_bottom_drawer(cx));
                        })),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().child(match active_tab {
                BottomDockTab::Terminal => self.terminal_pane.clone().into_any_element(),
                BottomDockTab::Decisions => self.decisions_pane.clone().into_any_element(),
                BottomDockTab::Workflows => self.workflows_pane.clone().into_any_element(),
            }))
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.close_settings(cx));
    }
}

impl Focusable for AgentsWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AgentsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let win_active = window.is_window_active();
        if self.bridge.read(cx).window_focused != win_active {
            self.bridge
                .update(cx, |b, _| b.set_window_focused(win_active));
        }

        let (
            t,
            sidebar_open,
            changes_open,
            drawer_open,
            selected_diff,
            settings_open,
            last_error,
            toast_items,
        ) = self.bridge.read_with(cx, |b, _| {
            let diff_data = b.agents_selected_diff.as_ref().map(|(path, staged)| {
                let rows = b
                    .diff_for(path, *staged)
                    .map(|d| {
                        if !d.file_diff.is_empty() || d.file_diff.truncated {
                            flatten_file_diff(&d.file_diff)
                        } else {
                            parse_unified_diff(&d.fallback_unified)
                        }
                    })
                    .unwrap_or_default();
                (path.clone(), *staged, rows)
            });
            (
                b.theme(),
                b.sidebar_open,
                b.agents_changes_open,
                b.agents_bottom_drawer_open,
                diff_data,
                b.settings_open,
                b.last_error.clone(),
                b.toasts.items().to_vec(),
            )
        });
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
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_bottom_drawer))
            .on_action(cx.listener(Self::on_cycle_view_mode))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_close_settings))
            .relative()
            .size_full()
            .bg(t.ground)
            .text_color(t.ink_primary)
            .font_family(FONT_UI)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.titlebar.clone())
            .when_some(last_error, |el, err| {
                el.child(
                    div()
                        .w_full()
                        .px(px(12.0))
                        .py(px(6.0))
                        .child(StudioCallout::render(
                            t,
                            CalloutTone::Error,
                            err,
                            None,
                            None,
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
                    .when(sidebar_open, |row| row.child(self.sidebar.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(self.transcript.clone())
                            .child(self.composer.clone())
                            .when(drawer_open, |col| {
                                col.child(self.render_bottom_drawer(t, cx))
                            }),
                    )
                    .when(changes_open, |row| {
                        let back_btn = selected_diff.as_ref().map(|_| {
                            StudioButton::new(
                                "agents-diff-back-btn",
                                "Back",
                                t,
                                ButtonVariant::Ghost,
                                Some(StudioIcon::Close),
                                false,
                            )
                            .h(px(22.0))
                            .px(px(6.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.clear_agents_diff(cx));
                            }))
                            .into_any_element()
                        });
                        row.child(
                            div()
                                .id("agents-changes-drawer")
                                .w(px(340.0))
                                .h_full()
                                .flex_shrink_0()
                                .bg(t.surface)
                                .border_l_1()
                                .border_color(t.grid_major)
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(if let Some((path, staged, rows)) = selected_diff {
                                    render_diff_panel(
                                        "agents-inline-diff",
                                        &path,
                                        staged,
                                        rows,
                                        t,
                                        back_btn,
                                    )
                                } else {
                                    self.git_pane.clone().into_any_element()
                                }),
                        )
                    }),
            )
            .when(settings_open, |root| {
                root.child(self.settings_modal.clone())
            })
            .when_some(toast_layer, |root, el| root.child(el))
    }
}

fn register_global_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewSession, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-j", ToggleBottomDrawer, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-`", ToggleBottomDrawer, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-o", CycleViewMode, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("AgentsWorkspace")),
        KeyBinding::new("escape", CloseSettings, Some("AgentsWorkspace")),
    ]);
    composer::register_keybindings(cx);
    code_editor::register_editor_keybindings(cx);
    editor_window::register_editor_window_keybindings(cx);
    explorer_pane::register_quick_open_keybindings(cx);
    terminal_pane::register_terminal_keybindings(cx);
    ui::primitives::register_input_keybindings(cx);
}

fn main() {
    skarn_runtime::crash_log::install_panic_hook();
    let cli_surface = StartupSurface::from_cli_args(std::env::args().skip(1));

    application()
        .with_assets(StudioAssetSource)
        .run(move |cx: &mut App| {
            if let Err(err) = theme::register_studio_fonts(cx) {
                eprintln!("skarn-gpui font registration warning: {err:#}");
            }
            register_global_keybindings(cx);

            let runtime = Arc::new(SkarnRuntime::new());
            if let Some(prefs_path) = runtime
                .preferences_path()
                .cloned()
                .or_else(|| skarn_runtime::agents_preferences::default_path().ok())
            {
                let _ = runtime
                    .agent_preferences()
                    .get_or_load(&runtime, &prefs_path);
            }
            init_app_globals(runtime, true, cx);

            let bridge = cx.global::<AppServices>().bridge.clone();
            let target = cli_surface.unwrap_or_else(|| bridge.read(cx).preferred_startup_surface());
            match target {
                StartupSurface::Agents => open_or_focus_agents_window(bridge, cx),
                StartupSurface::Editor => open_or_focus_editor_window(bridge, cx),
                StartupSurface::Both => {
                    open_or_focus_agents_window(bridge.clone(), cx);
                    open_or_focus_editor_window(bridge, cx);
                }
            }

            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{TestAppContext, VisualTestContext};
    use skarn_runtime::SkarnRuntime;

    use super::*;
    use crate::runtime_bridge::{filter_project_groups, TranscriptViewMode};
    use crate::theme::ThemeVariant;

    #[gpui::test]
    async fn headless_agents_window_renders_and_dispatches_workspace_and_settings_actions(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let window = cx
            .update(|cx| {
                let _ = theme::register_studio_fonts(cx);
                register_global_keybindings(cx);
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| AgentsWindow::new(bridge, cx))
                })
            })
            .await
            .expect("open headless window");

        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("window root");
        let (focus_handle, bridge) =
            root.read_with(&vcx, |w, _| (w.focus_handle.clone(), w.bridge.clone()));

        // Initial state: sidebar open, Normal transcript mode, settings closed, Basalt Dark
        bridge.read_with(&vcx, |b, _| {
            assert!(b.sidebar_open);
            assert!(!b.settings_open);
            assert_eq!(b.view_mode, TranscriptViewMode::Normal);
            assert_eq!(b.theme_variant, ThemeVariant::BasaltDark);
        });

        // Open Settings via Ctrl+, action and close via Esc action
        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&OpenSettings, window, cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.settings_open);
        });

        // Switch live across all 3 mineral themes
        for variant in [
            ThemeVariant::AlabasterDaylight,
            ThemeVariant::CordieriteGalaxy,
            ThemeVariant::BasaltDark,
        ] {
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| b.set_theme(variant, cx));
            });
            bridge.read_with(&vcx, |b, _| {
                assert_eq!(b.theme_variant, variant);
                assert_eq!(b.bootstrap.settings.theme, variant.settings_key());
            });
        }

        // Toggle local_only and persist
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.set_local_only(true, cx));
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.local_only);
        });

        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&CloseSettings, window, cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(!b.settings_open);
        });

        // Toggle sidebar via GPUI action
        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&ToggleSidebar, window, cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(!b.sidebar_open);
        });

        // Cycle transcript view mode via GPUI action
        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&CycleViewMode, window, cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(b.view_mode, TranscriptViewMode::Thinking);
        });

        // Create two sessions, rename, pin, search-filter, and delete with safe fallback
        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&NewSession, window, cx);
        });
        let sid_1 = bridge.read_with(&vcx, |b, _| b.active_session_id.clone().expect("sid 1"));

        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&NewSession, window, cx);
        });
        let sid_2 = bridge.read_with(&vcx, |b, _| b.active_session_id.clone().expect("sid 2"));
        assert_ne!(sid_1, sid_2);

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.rename_session(sid_1.clone(), "Refactor GPUI shell".into(), cx);
                b.pin_session(sid_1.clone(), true, cx);
            });
        });

        bridge.read_with(&vcx, |b, _| {
            let filtered = filter_project_groups(b.project_groups(), "gpui");
            let total: usize = filtered.iter().map(|g| g.sessions.len()).sum();
            assert_eq!(total, 1);
            assert_eq!(filtered[0].sessions[0].title, "Refactor GPUI shell");
            assert!(filtered[0].sessions[0].pinned);
        });

        // Delete active session (sid_2) and verify safe fallback
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.delete_session(sid_2.clone(), cx));
        });
        bridge.read_with(&vcx, |b, _| {
            assert_ne!(b.active_session_id.as_ref(), Some(&sid_2));
            assert!(b.snapshot.sessions.iter().all(|s| s.session_id != sid_2));
        });
    }

    #[gpui::test]
    async fn dual_window_editor_and_agents_share_one_runtime_and_edit_save_git_flow(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws_root = dir.path().join("workspace");
        std::fs::create_dir_all(ws_root.join("src")).expect("mkdir src");
        std::fs::write(
            ws_root.join("src/main.rs"),
            "fn main() {\n    println!(\"hi\");\n}\n",
        )
        .expect("write main.rs");

        // Init real git2 repository with initial commit
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main");
        let repo = git2::Repository::init_opts(&ws_root, &init_opts).expect("git init");
        {
            let mut cfg = repo.config().expect("config");
            cfg.set_str("user.name", "Skarn Test").expect("user.name");
            cfg.set_str("user.email", "test@skarn.local")
                .expect("user.email");
            let mut idx = repo.index().expect("index");
            idx.add_path(std::path::Path::new("src/main.rs"))
                .expect("add");
            idx.write().expect("write idx");
            let tree_id = idx.write_tree().expect("write tree");
            let tree = repo.find_tree(tree_id).expect("find tree");
            let sig = repo.signature().expect("sig");
            repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
                .expect("commit");
        }
        drop(repo);

        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let runtime_for_win = Arc::clone(&runtime);
        let agents_window = cx
            .update(|cx| {
                let _ = theme::register_studio_fonts(cx);
                register_global_keybindings(cx);
                ensure_registry(cx);
                cx.open_window(Default::default(), move |_, cx| {
                    let bridge = cx.new(|cx| {
                        RuntimeBridge::with_runtime(Arc::clone(&runtime_for_win), false, cx)
                    });
                    cx.new(|cx| AgentsWindow::new(bridge, cx))
                })
            })
            .await
            .expect("open agents");
        cx.update(|cx| {
            cx.global_mut::<WindowRegistry>().agents = Some(agents_window);
        });

        let mut vcx = VisualTestContext::from_window(agents_window.into(), cx);
        let agents_root = agents_window.root(&mut vcx).expect("agents root");
        let bridge = agents_root.read_with(&vcx, |w, _| w.bridge.clone());

        // Open peer EditorWindow from AgentsWindow and verify single shared runtime & handle reuse
        vcx.update(|_, cx| {
            open_or_focus_editor_window(bridge.clone(), cx);
        });
        vcx.run_until_parked();
        let first_editor = vcx.update(|_, cx| cx.global::<WindowRegistry>().editor);
        assert!(first_editor.is_some());

        // Calling again must reuse/focus the existing handle instead of creating a second one
        vcx.update(|_, cx| {
            open_or_focus_editor_window(bridge.clone(), cx);
        });
        vcx.run_until_parked();
        let second_editor = vcx.update(|_, cx| cx.global::<WindowRegistry>().editor);
        assert_eq!(first_editor, second_editor);

        let editor_handle = first_editor.expect("editor handle");
        let same_runtime = editor_handle
            .update(&mut vcx, |ed, _, cx| ed.bridge.read(cx).runtime())
            .expect("read editor bridge");
        assert!(Arc::ptr_eq(&runtime, &same_runtime));

        // Open workspace folder & file tab
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_folder_at(ws_root.to_string_lossy().to_string(), cx);
                b.open_file_tab("src/main.rs", cx);
            });
        });

        let buf_id = bridge.read_with(&vcx, |b, _| {
            assert_eq!(b.open_tabs.len(), 1);
            b.active_buffer_id.clone().expect("active buffer")
        });

        // Quick Open toggle & Explorer fuzzy match sanity
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_quick_open(cx));
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.quick_open_visible);
            let root = b.file_tree.root.as_ref().expect("tree root");
            let files = explorer_pane::collect_workspace_files(root);
            let hits = skarn_fs::fuzzy::fuzzy_find("mnrs", &files);
            assert_eq!(hits.len(), 1);
        });
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.close_quick_open(cx));
        });

        // Edit buffer -> dirty -> save -> disk updated & dirty cleared
        let updated = "fn main() {\n    println!(\"skarn gpui\");\n}\n";
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                assert!(b.apply_buffer_text(&buf_id, updated, cx));
            });
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.buffer_by_id(&buf_id).expect("buf").dirty);
        });

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                assert!(b.save_active_buffer(cx));
            });
        });
        assert_eq!(
            std::fs::read_to_string(ws_root.join("src/main.rs")).expect("read disk"),
            updated
        );
        bridge.read_with(&vcx, |b, _| {
            assert!(!b.buffer_by_id(&buf_id).expect("buf").dirty);
            assert_eq!(b.git_branch.as_deref(), Some("main"));
            assert_eq!(b.git_entries.len(), 1);
        });

        // Open working-tree diff -> stage -> verify staged diff -> unstage -> clean toggle
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_git_diff_tab("src/main.rs", false, cx);
            });
        });
        bridge.read_with(&vcx, |b, _| {
            let diff = b.diff_for("src/main.rs", false).expect("working diff");
            let rows = diff_view::flatten_file_diff(&diff.file_diff);
            assert_eq!(diff_view::diff_line_counts(&rows), (1, 1));
        });

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.git_stage("src/main.rs", cx);
            });
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.git_entries[0].is_staged());
        });

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.git_unstage("src/main.rs", cx);
            });
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(!b.git_entries[0].is_staged());
        });

        // Theme parity check across all 3 mineral themes
        for variant in ThemeVariant::ALL {
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| b.set_theme(variant, cx));
            });
            bridge.read_with(&vcx, |b, _| {
                let t = b.theme();
                assert_ne!(t.diff_add_bg, t.diff_rem_bg);
                assert_ne!(t.editor_gutter_ink, t.editor_gutter_active);
            });
        }
    }

    #[gpui::test]
    async fn peer_windows_close_and_reopen_independently_without_quitting(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let bridge = cx.update(|cx| {
            let _ = theme::register_studio_fonts(cx);
            register_global_keybindings(cx);
            init_app_globals(Arc::clone(&runtime), false, cx);
            cx.global::<AppServices>().bridge.clone()
        });

        // 1. Open AgentsWindow alone (zero EditorWindow instantiated)
        cx.update(|cx| {
            open_or_focus_agents_window(bridge.clone(), cx);
        });
        cx.run_until_parked();
        let agents_h1 = cx
            .update(|cx| cx.global::<WindowRegistry>().agents)
            .expect("agents window open");
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().editor.is_none()));

        // 2. Trigger Open Editor -> both peer windows open simultaneously
        cx.update(|cx| {
            open_or_focus_editor_window(bridge.clone(), cx);
        });
        cx.run_until_parked();
        let editor_h1 = cx
            .update(|cx| cx.global::<WindowRegistry>().editor)
            .expect("editor window open");
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().agents.is_some()));

        // 3. Close AgentsWindow -> EditorWindow remains open, responsive & receives bridge updates
        let _ = cx.update_window(agents_h1.into(), |_, window, cx| {
            clear_agents_window_handle(cx);
            window.remove_window();
        });
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().agents.is_none()));
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().editor.is_some()));

        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.set_theme(ThemeVariant::CordieriteGalaxy, cx);
            });
        });
        let theme_seen_in_editor = cx
            .update_window(editor_h1.into(), |view, _, cx| {
                let ed = view.downcast::<EditorWindow>().expect("EditorWindow");
                ed.read(cx).bridge.read(cx).theme_variant
            })
            .expect("editor still alive and responsive");
        assert_eq!(theme_seen_in_editor, ThemeVariant::CordieriteGalaxy);

        // 4. Trigger Agents from EditorWindow -> AgentsWindow reopens cleanly
        cx.update(|cx| {
            open_or_focus_agents_window(bridge.clone(), cx);
        });
        cx.run_until_parked();
        let agents_h2 = cx
            .update(|cx| cx.global::<WindowRegistry>().agents)
            .expect("agents window reopened");
        assert_ne!(agents_h1, agents_h2);

        // 5. Close EditorWindow -> AgentsWindow remains open and live
        let _ = cx.update_window(editor_h1.into(), |_, window, cx| {
            clear_editor_window_handle(cx);
            window.remove_window();
        });
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().editor.is_none()));
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().agents.is_some()));

        let theme_seen_in_agents = cx
            .update_window(agents_h2.into(), |view, _, cx| {
                let ag = view.downcast::<AgentsWindow>().expect("AgentsWindow");
                ag.read(cx).bridge.read(cx).theme_variant
            })
            .expect("agents still alive and responsive");
        assert_eq!(theme_seen_in_agents, ThemeVariant::CordieriteGalaxy);

        // Also confirm startup surface + CLI flag parsing
        assert_eq!(
            StartupSurface::from_cli_args(["--editor".to_string()]),
            Some(StartupSurface::Editor)
        );
        assert_eq!(
            StartupSurface::from_cli_args(["--both".to_string()]),
            Some(StartupSurface::Both)
        );
        assert_eq!(
            StartupSurface::from_cli_args(["--agents".to_string()]),
            Some(StartupSurface::Agents)
        );
    }

    #[gpui::test]
    async fn g5_lazy_browser_bottom_dock_workflows_decisions_and_toasts_work_headlessly(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let bridge = cx.update(|cx| {
            let _ = theme::register_studio_fonts(cx);
            register_global_keybindings(cx);
            init_app_globals(Arc::clone(&runtime), false, cx);
            cx.global::<AppServices>().bridge.clone()
        });

        cx.update(|cx| {
            open_or_focus_agents_window(bridge.clone(), cx);
            open_or_focus_editor_window(bridge.clone(), cx);
        });
        cx.run_until_parked();

        let (agents_h, editor_h) = cx.update(|cx| {
            let reg = cx.global::<WindowRegistry>();
            (
                reg.agents.expect("agents open"),
                reg.editor.expect("editor open"),
            )
        });

        // Strict lazy invariant: zero WebView2 controllers created on normal boot.
        let has_host_at_boot = cx
            .update_window(editor_h.into(), |view, _, cx| {
                let ed = view.downcast::<EditorWindow>().expect("EditorWindow");
                ed.read(cx).has_live_browser_host(cx)
            })
            .expect("read editor");
        assert!(!has_host_at_boot);

        // Ctrl+J toggles bottom dock in EditorWindow and drawer in AgentsWindow.
        let _ = cx.update_window(editor_h.into(), |view, window, cx| {
            let ed = view.downcast::<EditorWindow>().expect("EditorWindow");
            let fh = ed.read(cx).focus_handle.clone();
            fh.dispatch_action(&editor_window::EditorToggleBottomDock, window, cx);
        });
        assert!(cx.update(|cx| bridge.read(cx).bottom_dock_open));

        let _ = cx.update_window(agents_h.into(), |view, window, cx| {
            let ag = view.downcast::<AgentsWindow>().expect("AgentsWindow");
            let fh = ag.read(cx).focus_handle.clone();
            fh.dispatch_action(&ToggleBottomDrawer, window, cx);
        });
        assert!(cx.update(|cx| bridge.read(cx).agents_bottom_drawer_open));

        // Switch AgentsWindow left rail to Automations and back to Sessions.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.set_agents_sidebar_tab(runtime_bridge::AgentsSidebarTab::Automations, cx);
            });
            assert_eq!(
                bridge.read(cx).agents_sidebar_tab,
                runtime_bridge::AgentsSidebarTab::Automations
            );
            bridge.update(cx, |b, cx| {
                b.set_agents_sidebar_tab(runtime_bridge::AgentsSidebarTab::Sessions, cx);
            });
        });

        // Live Browser toggle + Console context bridge.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.toggle_live_browser(cx);
                assert!(b.live_browser_open);
                b.queue_composer_context("### Console\n- error boom".into(), cx);
                assert!(!b.toasts.is_empty());
                b.set_live_browser_open(false, cx);
                assert!(!b.live_browser_open);
            });
        });

        // Decisions grant display & 1-click revoke call path.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.scoped_grants.push(skarn_protocol::ScopedGrantDto {
                    action_class: skarn_protocol::ActionClassDto::FileEdit,
                    target_pattern: "src/**/*.rs".into(),
                    decision: skarn_protocol::GrantDecisionDto::AllowSession,
                    max_risk: skarn_protocol::RiskLevelDto::Medium,
                });
                assert_eq!(b.scoped_grants.len(), 1);
                b.revoke_scoped_grant(
                    skarn_protocol::ActionClassDto::FileEdit,
                    "src/**/*.rs".into(),
                    true,
                    cx,
                );
                assert!(b.scoped_grants.is_empty());
            });
        });

        // Sound cues toggle persists cleanly.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                let prev = b.sound_cues_enabled;
                b.set_sound_cues_enabled(!prev, cx);
                assert_eq!(b.sound_cues_enabled, !prev);
            });
        });
    }
}
