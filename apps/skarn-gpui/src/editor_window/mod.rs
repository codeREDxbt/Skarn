//! Dual-Window Native GPUI Code Editor Shell (`EditorWindow`).
//!
//! Composes a clean Studio v3 3-column workbench inside the SAME OS process
//! and sharing the exact same `Entity<RuntimeBridge>` (`Arc<SkarnRuntime>`) as
//! `AgentsWindow`:
//! 1. **Left Sidebar (`240px`, collapsible `Ctrl+B`):** Tabbed rail (`Files` | `Changes`).
//! 2. **Center Workbench (`flex: 1`):** Tab strip (open files + diff tabs, dirty dot,
//!    close button, `Ctrl+W`) above `CodeEditorView` or `DiffView` (`StudioEmptyState` when empty).
//! 3. **Right Agent Dock (`380px`, collapsible `Ctrl+Shift+A`):** Reuses G2/G3's exact
//!    `TranscriptView` + `ComposerView` bound to the active session.

use gpui::{
    actions, div, prelude::*, px, App, Context, Entity, FocusHandle, Focusable, KeyBinding,
    MouseButton, MouseMoveEvent, MouseUpEvent, Render, Task, Window,
};
use skarn_runtime::AppSurface;

use crate::code_editor::CodeEditorView;
use crate::command_palette::CommandPaletteModal;
use crate::composer::ComposerView;
use crate::decisions_pane::DecisionsPaneView;
use crate::explorer_pane::{ExplorerPaneView, QuickOpenModal};
use crate::git_pane::GitPaneView;
use crate::live_browser::LiveBrowserView;
use crate::media_preview::{
    is_pdf_path, BoundedMediaImageCache, DecodedMediaImage, PdfWebViewHost,
    PREVIEW_IMAGE_CACHE_CAPACITY,
};
use crate::runtime_bridge::{BottomDockTab, EditorTabKind, RuntimeBridge, SettingsTab};
use crate::settings_modal::SettingsModalView;
use crate::terminal_pane::TerminalPaneView;
use crate::theme::{FONT_UI, SPACE_2, SPACE_3};
use crate::toasts::render_toast_stack;
use crate::transcript::TranscriptView;
use crate::ui::{CalloutTone, StudioButton, StudioCallout, StudioIcon};
use crate::workflows_pane::WorkflowsPaneView;

mod docks;
mod titlebar;
mod workbench;

actions!(
    editor_workspace,
    [
        EditorOpenFolder,
        EditorToggleLeftSidebar,
        EditorToggleRightDock,
        EditorToggleBottomDock,
        EditorToggleLiveBrowser,
        EditorOpenQuickOpen,
        EditorOpenCommandPalette,
        EditorOpenTranscriptSearch,
        EditorCloseTab,
        EditorOpenSettings,
        EditorEscapeOverlay,
    ]
);

pub fn register_editor_window_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-o", EditorOpenFolder, Some("EditorWorkspace")),
        KeyBinding::new("ctrl-b", EditorToggleLeftSidebar, Some("EditorWorkspace")),
        KeyBinding::new(
            "ctrl-shift-a",
            EditorToggleRightDock,
            Some("EditorWorkspace"),
        ),
        KeyBinding::new("ctrl-j", EditorToggleBottomDock, Some("EditorWorkspace")),
        KeyBinding::new("ctrl-`", EditorToggleBottomDock, Some("EditorWorkspace")),
        KeyBinding::new(
            "ctrl-shift-l",
            EditorToggleLiveBrowser,
            Some("EditorWorkspace"),
        ),
        KeyBinding::new("ctrl-p", EditorOpenQuickOpen, Some("EditorWorkspace")),
        KeyBinding::new("ctrl-k", EditorOpenCommandPalette, Some("EditorWorkspace")),
        KeyBinding::new(
            "ctrl-f",
            EditorOpenTranscriptSearch,
            Some("EditorWorkspace"),
        ),
        KeyBinding::new("ctrl-w", EditorCloseTab, Some("EditorWorkspace")),
        KeyBinding::new("ctrl-,", EditorOpenSettings, Some("EditorWorkspace")),
        KeyBinding::new("escape", EditorEscapeOverlay, Some("EditorWorkspace")),
    ]);
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ResizeDrag {
    Left,
    Right,
    Bottom,
}

pub(crate) const EDITOR_EMPTY_SUBTITLE: &str =
    "Select a file in the explorer or press Ctrl+P to Quick Open.";

pub struct EditorWindow {
    pub bridge: Entity<RuntimeBridge>,
    explorer: Entity<ExplorerPaneView>,
    git_pane: Entity<GitPaneView>,
    code_editor: Entity<CodeEditorView>,
    transcript: Entity<TranscriptView>,
    composer: Entity<ComposerView>,
    terminal_pane: Entity<TerminalPaneView>,
    decisions_pane: Entity<DecisionsPaneView>,
    workflows_pane: Entity<WorkflowsPaneView>,
    live_browser: Entity<LiveBrowserView>,
    quick_open: Entity<QuickOpenModal>,
    pub(crate) command_palette: Entity<CommandPaletteModal>,
    settings_modal: Entity<SettingsModalView>,
    resize_drag: Option<(ResizeDrag, f32, f32)>,
    binary_image_path: Option<std::path::PathBuf>,
    binary_image_data: Option<DecodedMediaImage>,
    binary_image_cache: BoundedMediaImageCache<DecodedMediaImage>,
    binary_image_error: Option<String>,
    binary_image_gen: u64,
    _binary_image_task: Task<()>,
    pdf_host: Option<PdfWebViewHost>,
    last_pdf_rect: Option<(f32, f32, f32, f32)>,
    pdf_init_error: Option<String>,
    last_observer_key: u64,
    startup_intro_active: bool,
    startup_intro_started_at: Option<std::time::Instant>,
    pub focus_handle: FocusHandle,
}

impl EditorWindow {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_with_startup_intro(bridge, false, cx)
    }

    pub fn new_with_startup_intro(
        bridge: Entity<RuntimeBridge>,
        show_intro: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        bridge.read(cx).record_surface_focus(AppSurface::Editor);
        let explorer = cx.new(|cx| ExplorerPaneView::new(bridge.clone(), cx));
        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), false, cx));
        let code_editor = cx.new(|cx| CodeEditorView::new(bridge.clone(), cx));
        let composer = cx.new(|cx| ComposerView::new_compact(bridge.clone(), cx));
        let composer_for_search = composer.downgrade();
        let on_search_dismiss: crate::transcript::SearchDismissCallback =
            std::sync::Arc::new(move |window, cx| {
                let _ = composer_for_search.update(cx, |c, cx| c.focus(window, cx));
            });
        let transcript = cx.new(|cx| {
            TranscriptView::new_with_options(bridge.clone(), true, Some(on_search_dismiss), cx)
        });
        let terminal_pane = cx.new(|cx| TerminalPaneView::new(bridge.clone(), cx));
        let decisions_pane =
            cx.new(|cx| DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true));
        let workflows_pane =
            cx.new(|cx| WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true));
        // Strict lazy invariant: LiveBrowserView::new allocates zero WebView2 instances.
        let live_browser = cx.new(|cx| LiveBrowserView::new(bridge.clone(), cx));
        let quick_open = cx.new(|cx| QuickOpenModal::new(bridge.clone(), cx));
        let editor_for_palette = code_editor.downgrade();
        let on_palette_dismiss: crate::command_palette::PaletteDismissCallback =
            std::sync::Arc::new(move |window, cx| {
                let _ = editor_for_palette.update(cx, |ed, cx| ed.focus(window, cx));
            });
        let command_palette = cx
            .new(|cx| CommandPaletteModal::new(bridge.clone(), true, Some(on_palette_dismiss), cx));
        let settings_modal = cx.new(|cx| SettingsModalView::new(bridge.clone(), cx));

        let initial_key = bridge.read(cx).editor_window_observer_key();
        cx.observe(&bridge, |this, b, cx| {
            let (key, settings_open, show_pdf) = b.read_with(cx, |br, _| {
                let show_pdf = !br.live_browser_open
                    && !br.settings_open
                    && !br.command_palette_open
                    && !br.quick_open_visible
                    && matches!(
                        br.active_tab,
                        Some(EditorTabKind::Binary { ref path, .. })
                            if is_pdf_path(path.as_str())
                    );
                (br.editor_window_observer_key(), br.settings_open, show_pdf)
            });
            if !show_pdf && this.pdf_host.is_some() {
                this.pdf_host = None;
                this.last_pdf_rect = None;
            }
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if settings_open {
                this.settings_modal
                    .update(cx, |m, cx| m.sync_from_runtime(cx));
            }
            this.sync_active_binary_media(cx);
            cx.notify();
        })
        .detach();

        let mut view = Self {
            bridge,
            explorer,
            git_pane,
            code_editor,
            transcript,
            composer,
            terminal_pane,
            decisions_pane,
            workflows_pane,
            live_browser,
            quick_open,
            command_palette,
            settings_modal,
            resize_drag: None,
            binary_image_path: None,
            binary_image_data: None,
            binary_image_cache: BoundedMediaImageCache::new(PREVIEW_IMAGE_CACHE_CAPACITY),
            binary_image_error: None,
            binary_image_gen: 0,
            _binary_image_task: Task::ready(()),
            pdf_host: None,
            last_pdf_rect: None,
            pdf_init_error: None,
            last_observer_key: initial_key,
            startup_intro_active: show_intro && !cx.reduce_motion(),
            startup_intro_started_at: if show_intro && !cx.reduce_motion() {
                Some(std::time::Instant::now())
            } else {
                None
            },
            focus_handle: cx.focus_handle(),
        };
        view.sync_active_binary_media(cx);
        view
    }

    pub fn has_live_browser_host(&self, cx: &App) -> bool {
        self.live_browser.read(cx).has_live_host()
    }

    fn on_open_folder(&mut self, _: &EditorOpenFolder, _: &mut Window, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| b.prompt_open_folder(cx));
    }

    fn on_toggle_left(
        &mut self,
        _: &EditorToggleLeftSidebar,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge
            .update(cx, |b, cx| b.toggle_editor_left_sidebar(cx));
    }

    fn on_toggle_right(
        &mut self,
        _: &EditorToggleRightDock,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge
            .update(cx, |b, cx| b.toggle_editor_right_dock(cx));
    }

    fn on_toggle_bottom(
        &mut self,
        _: &EditorToggleBottomDock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_bottom_dock(cx));
        let open_term = self.bridge.read_with(cx, |b, _| {
            b.bottom_dock_open && b.bottom_dock_tab == BottomDockTab::Terminal
        });
        if open_term {
            self.terminal_pane.update(cx, |t, cx| t.focus(window, cx));
        }
    }

    fn on_toggle_live_browser(
        &mut self,
        _: &EditorToggleLiveBrowser,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_live_browser(cx));
    }

    fn on_open_quick_open(
        &mut self,
        _: &EditorOpenQuickOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_quick_open(cx));
        if self.bridge.read(cx).quick_open_visible {
            self.quick_open
                .update(cx, |q, cx| q.focus_input(window, cx));
        }
    }

    fn on_close_tab(&mut self, _: &EditorCloseTab, _: &mut Window, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| b.close_active_tab(cx));
    }

    fn on_open_settings(&mut self, _: &EditorOpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.bridge
            .update(cx, |b, cx| b.open_settings(SettingsTab::Providers, cx));
    }

    fn on_open_command_palette(
        &mut self,
        _: &EditorOpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |b, cx| b.toggle_command_palette(cx));
        if self.bridge.read(cx).command_palette_open {
            self.command_palette
                .update(cx, |p, cx| p.focus_input(window, cx));
        }
    }

    fn on_open_transcript_search(
        &mut self,
        _: &EditorOpenTranscriptSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bridge.read(cx).editor_right_dock_open {
            self.transcript
                .update(cx, |t, cx| t.open_search(window, cx));
        }
    }

    fn on_escape(&mut self, _: &EditorEscapeOverlay, window: &mut Window, cx: &mut Context<Self>) {
        if self.resize_drag.take().is_some() {
            cx.notify();
        } else if self.bridge.read(cx).command_palette_open {
            self.bridge.update(cx, |b, cx| b.close_command_palette(cx));
            self.code_editor.update(cx, |ed, cx| ed.focus(window, cx));
        } else if self.bridge.read(cx).live_browser_open {
            self.bridge
                .update(cx, |b, cx| b.set_live_browser_open(false, cx));
            self.code_editor.update(cx, |ed, cx| ed.focus(window, cx));
        } else if self.transcript.read(cx).is_search_open() {
            self.transcript
                .update(cx, |t, cx| t.close_search(window, cx));
        } else if self.bridge.read(cx).quick_open_visible {
            self.bridge.update(cx, |b, cx| b.close_quick_open(cx));
            self.code_editor.update(cx, |ed, cx| ed.focus(window, cx));
        } else if self.bridge.read(cx).settings_open {
            self.bridge.update(cx, |b, cx| b.close_settings(cx));
            self.code_editor.update(cx, |ed, cx| ed.focus(window, cx));
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, start_pos, start_dim)) = self.resize_drag else {
            return;
        };
        match kind {
            ResizeDrag::Left => {
                let dx = f32::from(event.position.x) - start_pos;
                self.bridge
                    .update(cx, |b, cx| b.set_editor_left_width(start_dim + dx, cx));
            }
            ResizeDrag::Right => {
                let dx = f32::from(event.position.x) - start_pos;
                self.bridge
                    .update(cx, |b, cx| b.set_editor_right_width(start_dim - dx, cx));
            }
            ResizeDrag::Bottom => {
                let dy = f32::from(event.position.y) - start_pos;
                self.bridge
                    .update(cx, |b, cx| b.set_bottom_dock_height(start_dim - dy, cx));
            }
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.resize_drag = None;
    }
}

impl Focusable for EditorWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for EditorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.startup_intro_active {
            window.request_animation_frame();
        }
        let _perf = crate::perf::render_scope(crate::perf::PerfView::EditorWindow);
        let win_active = window.is_window_active();
        if self.bridge.read(cx).window_focused != win_active {
            self.bridge
                .update(cx, |b, _| b.set_window_focused(win_active));
        }

        let (
            t,
            left_open,
            right_open,
            right_w,
            quick_open_open,
            command_palette_open,
            settings_open,
            last_error,
            toast_items,
        ) = self.bridge.read_with(cx, |b, _| {
            (
                b.theme(),
                b.editor_left_sidebar_open,
                b.editor_right_dock_open,
                b.editor_right_width_px,
                b.quick_open_visible,
                b.command_palette_open,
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
            .id("skarn-editor-root")
            .key_context("EditorWorkspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_open_folder))
            .on_action(cx.listener(Self::on_toggle_left))
            .on_action(cx.listener(Self::on_toggle_right))
            .on_action(cx.listener(Self::on_toggle_bottom))
            .on_action(cx.listener(Self::on_toggle_live_browser))
            .on_action(cx.listener(Self::on_open_quick_open))
            .on_action(cx.listener(Self::on_open_command_palette))
            .on_action(cx.listener(Self::on_open_transcript_search))
            .on_action(cx.listener(Self::on_close_tab))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_escape))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .relative()
            .size_full()
            .bg(t.ground)
            .text_color(t.ink_primary)
            .font_family(FONT_UI)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.render_titlebar(t, window, cx))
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
                                    "editor-error-banner-dismiss",
                                    t,
                                    StudioIcon::Close,
                                    22.0,
                                    t.err,
                                    t.tint_err,
                                )
                                .tooltip(crate::ui::studio_tooltip(t, "Dismiss error"))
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
                    .when(left_open, |row| {
                        row.child(self.render_left_sidebar(t, cx)).child(
                            div()
                                .id("editor-left-resize-handle")
                                .group("editor-left-resize-grp")
                                .w(px(7.0))
                                .mx(px(-3.0))
                                .relative()
                                .h_full()
                                .flex_shrink_0()
                                .cursor_col_resize()
                                .flex()
                                .justify_center()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                                        let w = this.bridge.read(cx).editor_left_width_px;
                                        this.resize_drag =
                                            Some((ResizeDrag::Left, f32::from(ev.position.x), w));
                                    }),
                                )
                                .child(
                                    div()
                                        .w(px(1.0))
                                        .h_full()
                                        .bg(t.grid_minor)
                                        .group_hover("editor-left-resize-grp", move |s| {
                                            s.bg(t.pyrite)
                                        }),
                                ),
                        )
                    })
                    .child(self.render_center_workbench(t, cx))
                    .when(right_open, |row| {
                        row.child(
                            div()
                                .id("editor-right-resize-handle")
                                .group("editor-right-resize-grp")
                                .w(px(7.0))
                                .mx(px(-3.0))
                                .relative()
                                .h_full()
                                .flex_shrink_0()
                                .cursor_col_resize()
                                .flex()
                                .justify_center()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                                        let w = this.bridge.read(cx).editor_right_width_px;
                                        this.resize_drag =
                                            Some((ResizeDrag::Right, f32::from(ev.position.x), w));
                                    }),
                                )
                                .child(
                                    div()
                                        .w(px(1.0))
                                        .h_full()
                                        .bg(t.grid_minor)
                                        .group_hover("editor-right-resize-grp", move |s| {
                                            s.bg(t.pyrite)
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .w(px(right_w))
                                .h_full()
                                .flex_shrink_0()
                                .bg(t.ground)
                                .border_l_1()
                                .border_color(t.grid_major)
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(self.transcript.clone())
                                .child(self.composer.clone()),
                        )
                    }),
            )
            .when(quick_open_open, |root| root.child(self.quick_open.clone()))
            .when(command_palette_open, |root| {
                root.child(self.command_palette.clone())
            })
            .when(settings_open, |root| {
                root.child(self.settings_modal.clone())
            })
            .when_some(toast_layer, |root, el| root.child(el))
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

#[cfg(test)]
mod tests;
