#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod composer;
mod markdown;
mod runtime_bridge;
mod settings_modal;
mod sidebar;
mod theme;
mod titlebar;
mod transcript;
mod ui;

use gpui::{
    actions, div, prelude::*, px, size, App, Bounds, Context, Entity, FocusHandle, Focusable,
    KeyBinding, Render, TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use gpui_platform::application;

use composer::ComposerView;
use runtime_bridge::{RuntimeBridge, SettingsTab};
use settings_modal::SettingsModalView;
use sidebar::SidebarView;
use theme::FONT_UI;
use titlebar::TitlebarView;
use transcript::TranscriptView;
use ui::{CalloutTone, StudioAssetSource, StudioCallout};

actions!(
    agents_workspace,
    [
        NewSession,
        ToggleSidebar,
        CycleViewMode,
        OpenSettings,
        CloseSettings
    ]
);

pub struct AgentsWindow {
    bridge: Entity<RuntimeBridge>,
    titlebar: Entity<TitlebarView>,
    sidebar: Entity<SidebarView>,
    transcript: Entity<TranscriptView>,
    composer: Entity<ComposerView>,
    settings_modal: Entity<SettingsModalView>,
    focus_handle: FocusHandle,
}

impl AgentsWindow {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let titlebar = cx.new(|cx| TitlebarView::new(bridge.clone(), cx));
        let sidebar = cx.new(|cx| SidebarView::new(bridge.clone(), cx));
        let transcript = cx.new(|cx| TranscriptView::new(bridge.clone(), cx));
        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, sidebar_open, settings_open, last_error) = self.bridge.read_with(cx, |b, _| {
            (
                b.theme(),
                b.sidebar_open,
                b.settings_open,
                b.last_error.clone(),
            )
        });

        div()
            .id("skarn-agents-root")
            .key_context("AgentsWorkspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_new_session))
            .on_action(cx.listener(Self::on_toggle_sidebar))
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
                            .child(self.composer.clone()),
                    ),
            )
            .when(settings_open, |root| {
                root.child(self.settings_modal.clone())
            })
    }
}

fn register_global_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewSession, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-o", CycleViewMode, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("AgentsWorkspace")),
        KeyBinding::new("escape", CloseSettings, Some("AgentsWorkspace")),
    ]);
    composer::register_keybindings(cx);
    ui::primitives::register_input_keybindings(cx);
}

fn main() {
    skarn_runtime::crash_log::install_panic_hook();

    application()
        .with_assets(StudioAssetSource)
        .run(|cx: &mut App| {
            if let Err(err) = theme::register_studio_fonts(cx) {
                eprintln!("skarn-gpui font registration warning: {err:#}");
            }
            register_global_keybindings(cx);

            let bounds = Bounds::centered(None, size(px(1240.0), px(820.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Skarn Agents".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                window_min_size: Some(size(px(820.0), px(560.0))),
                app_id: Some("app.skarn.gpui".into()),
                ..Default::default()
            };

            cx.open_window(options, |window, cx| {
                let bridge = cx.new(RuntimeBridge::new);
                let root = cx.new(|cx| AgentsWindow::new(bridge, cx));
                let composer = root.read(cx).composer.clone();
                composer.update(cx, |c, cx| c.focus(window, cx));
                root
            })
            .detach_and_log_err(cx);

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
}
