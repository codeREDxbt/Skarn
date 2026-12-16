#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod composer;
mod runtime_bridge;
mod sidebar;
mod theme;
mod titlebar;
mod transcript;

use gpui::{
    actions, div, prelude::*, px, size, App, Bounds, Context, Entity, FocusHandle, Focusable,
    KeyBinding, Render, TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use gpui_platform::application;

use composer::ComposerView;
use runtime_bridge::RuntimeBridge;
use sidebar::SidebarView;
use theme::{StudioTheme, FONT_UI};
use titlebar::TitlebarView;
use transcript::TranscriptView;

actions!(agents_workspace, [NewSession, ToggleSidebar, CycleViewMode]);

pub struct AgentsWindow {
    bridge: Entity<RuntimeBridge>,
    titlebar: Entity<TitlebarView>,
    sidebar: Entity<SidebarView>,
    transcript: Entity<TranscriptView>,
    composer: Entity<ComposerView>,
    theme: StudioTheme,
    focus_handle: FocusHandle,
}

impl AgentsWindow {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let theme = StudioTheme::basalt_dark();
        let titlebar = cx.new(|cx| TitlebarView::new(bridge.clone(), theme, cx));
        let sidebar = cx.new(|cx| SidebarView::new(bridge.clone(), theme, cx));
        let transcript = cx.new(|cx| TranscriptView::new(bridge.clone(), theme, cx));
        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), theme, cx));

        cx.observe(&bridge, |_, _, cx| cx.notify()).detach();

        Self {
            bridge,
            titlebar,
            sidebar,
            transcript,
            composer,
            theme,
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
}

impl Focusable for AgentsWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AgentsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let (sidebar_open, last_error) = self
            .bridge
            .read_with(cx, |b, _| (b.sidebar_open, b.last_error.clone()));

        div()
            .id("skarn-agents-root")
            .key_context("AgentsWorkspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_new_session))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_cycle_view_mode))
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
                        .px(px(14.0))
                        .py(px(6.0))
                        .bg(t.err_well)
                        .border_b_1()
                        .border_color(t.err)
                        .text_size(px(12.0))
                        .text_color(t.err)
                        .child(err),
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
    }
}

fn register_global_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewSession, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-o", CycleViewMode, Some("AgentsWorkspace")),
    ]);
    composer::register_keybindings(cx);
}

fn main() {
    skarn_runtime::crash_log::install_panic_hook();

    application().run(|cx: &mut App| {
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
    use crate::runtime_bridge::TranscriptViewMode;

    #[gpui::test]
    async fn headless_agents_window_renders_and_dispatches_workspace_actions(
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

        // Initial state: sidebar open, Normal transcript mode
        bridge.read_with(&vcx, |b, _| {
            assert!(b.sidebar_open);
            assert_eq!(b.view_mode, TranscriptViewMode::Normal);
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

        // Create a new session via GPUI action
        let before_count = bridge.read_with(&vcx, |b, _| b.snapshot.sessions.len());
        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&NewSession, window, cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.snapshot.sessions.len() >= before_count);
            assert!(b.active_session_id.is_some());
        });
    }
}
