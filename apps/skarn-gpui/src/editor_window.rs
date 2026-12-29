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
    actions, div, prelude::*, px, AnyElement, App, Context, Entity, FocusHandle, Focusable,
    FontWeight, KeyBinding, MouseButton, MouseMoveEvent, MouseUpEvent, Render, Window,
    WindowControlArea,
};
use skarn_runtime::AppSurface;

use crate::code_editor::CodeEditorView;
use crate::command_palette::CommandPaletteModal;
use crate::composer::ComposerView;
use crate::decisions_pane::DecisionsPaneView;
use crate::diff_view::{flatten_file_diff, parse_unified_diff, render_diff_panel};
use crate::explorer_pane::{ExplorerPaneView, QuickOpenModal};
use crate::git_pane::GitPaneView;
use crate::live_browser::LiveBrowserView;
use crate::open_or_focus_agents_window;
use crate::runtime_bridge::{
    format_file_size_bytes, BottomDockTab, EditorLeftTab, EditorTabKind, RuntimeBridge, SettingsTab,
};
use crate::settings_modal::SettingsModalView;
use crate::terminal_pane::TerminalPaneView;
use crate::theme::{
    tabular_nums, StudioTheme, DRAWER_HEADER_H, FONT_MONO, FONT_UI, PANE_HEADER_H, RADIUS_1,
    RADIUS_PILL, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF, TITLEBAR_HEIGHT_PX, TYPE_BADGE,
    TYPE_META, TYPE_UI,
};
use crate::toasts::render_toast_stack;
use crate::transcript::TranscriptView;
use crate::ui::{
    context_menu::open_file_externally, icon, ButtonVariant, CalloutTone, StudioButton,
    StudioCallout, StudioEmptyState, StudioIcon, ICON_LG, ICON_SM,
};
use crate::workflows_pane::WorkflowsPaneView;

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
    last_observer_key: u64,
    pub focus_handle: FocusHandle,
}

impl EditorWindow {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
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
            let (key, settings_open) = b.read_with(cx, |br, _| {
                (br.editor_window_observer_key(), br.settings_open)
            });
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

        Self {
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
            last_observer_key: initial_key,
            focus_handle: cx.focus_handle(),
        }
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

    fn render_titlebar(
        &mut self,
        t: StudioTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (
            ws_name,
            active_label,
            left_open,
            right_open,
            bottom_open,
            browser_open,
            settings_open,
        ) = self.bridge.read_with(cx, |b, _| {
            let label = if b.live_browser_open {
                "Live Browser".to_string()
            } else {
                match &b.active_tab {
                    Some(EditorTabKind::File(id)) => b
                        .buffer_by_id(id)
                        .map(|buf| buf.path.as_str().to_string())
                        .unwrap_or_else(|| b.workspace_display_name()),
                    Some(EditorTabKind::Diff { path, staged }) => {
                        let side = if *staged { "staged" } else { "working" };
                        format!("{} ({side})", path.as_str())
                    }
                    Some(EditorTabKind::Binary { path, .. }) => path.as_str().to_string(),
                    None => b.workspace_display_name(),
                }
            };
            (
                b.workspace_display_name(),
                label,
                b.editor_left_sidebar_open,
                b.editor_right_dock_open,
                b.bottom_dock_open,
                b.live_browser_open,
                b.settings_open,
            )
        });
        let maximized = window.is_maximized();
        let bridge_for_agents = self.bridge.clone();

        div()
            .id("editor-titlebar")
            .h(px(TITLEBAR_HEIGHT_PX))
            .w_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.grid_minor)
            .px(px(SPACE_2))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            // Zone 1: Brand + left sidebar toggle + workspace pill
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .id("editor-brand-drag")
                            .window_control_area(WindowControlArea::Drag)
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(StudioIcon::Emblem, ICON_LG, t.pyrite)),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-left-toggle",
                            t,
                            StudioIcon::Sidebar,
                            28.0,
                            if left_open {
                                t.ink_bright
                            } else {
                                t.ink_secondary
                            },
                            t.surface_hover,
                        )
                        .bg(if left_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_1()
                        .border_color(if left_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge
                                .update(cx, |b, cx| b.toggle_editor_left_sidebar(cx));
                        })),
                    )
                    .child(
                        div()
                            .max_w(px(180.0))
                            .truncate()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .child(ws_name),
                    ),
            )
            // Zone 2: Center active file / diff label + drag region
            .child(
                div()
                    .id("editor-center-drag")
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(SPACE_3))
                    .child(
                        div()
                            .max_w(px(440.0))
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_UI))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_bright)
                            .child(active_label),
                    ),
            )
            // Zone 3: Quick Open + Agents peer button + Agent dock toggle + Settings + caption controls
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        StudioButton::new(
                            "editor-quick-open-btn",
                            "Quick Open",
                            t,
                            ButtonVariant::Ghost,
                            Some(StudioIcon::Search),
                            false,
                        )
                        .h(px(28.0))
                        .px(px(SPACE_2))
                        .tooltip(crate::ui::studio_tooltip(t, "Quick Open (Ctrl+P)"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.bridge.update(cx, |b, cx| b.toggle_quick_open(cx));
                            if this.bridge.read(cx).quick_open_visible {
                                this.quick_open
                                    .update(cx, |q, cx| q.focus_input(window, cx));
                            }
                        })),
                    )
                    // Borderless ghost toggle for on-demand lazy Live Browser
                    .child(
                        StudioButton::new(
                            "editor-live-browser-toggle",
                            "Live Browser",
                            t,
                            ButtonVariant::Ghost,
                            Some(StudioIcon::Globe),
                            false,
                        )
                        .h(px(28.0))
                        .px(px(SPACE_2))
                        .bg(if browser_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_color(if browser_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .text_color(if browser_open {
                            t.ink_bright
                        } else {
                            t.ink_secondary
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.toggle_live_browser(cx));
                        })),
                    )
                    // Terminal / Process bottom dock toggle (Ctrl+J / Ctrl+`)
                    .child(
                        StudioButton::icon_only(
                            "editor-bottom-dock-toggle",
                            t,
                            StudioIcon::Terminal,
                            28.0,
                            if bottom_open {
                                t.pyrite
                            } else {
                                t.ink_secondary
                            },
                            t.surface_hover,
                        )
                        .bg(if bottom_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_1()
                        .border_color(if bottom_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .tooltip(crate::ui::studio_tooltip(t, "Toggle bottom dock (Ctrl+J)"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.bridge.update(cx, |b, cx| b.toggle_bottom_dock(cx));
                            if this.bridge.read(cx).bottom_dock_open
                                && this.bridge.read(cx).bottom_dock_tab == BottomDockTab::Terminal
                            {
                                this.terminal_pane.update(cx, |t, cx| t.focus(window, cx));
                            }
                        })),
                    )
                    // Single hairline-bordered peer button returning to Standalone Agents window
                    .child(
                        StudioButton::new(
                            "editor-open-agents-peer-btn",
                            "Agents",
                            t,
                            ButtonVariant::Hairline,
                            Some(StudioIcon::Spark),
                            false,
                        )
                        .h(px(28.0))
                        .px(px(SPACE_2))
                        .on_click(move |_, _, cx| {
                            open_or_focus_agents_window(bridge_for_agents.clone(), cx);
                        }),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-right-dock-toggle",
                            t,
                            StudioIcon::PanelRight,
                            28.0,
                            if right_open {
                                t.pyrite
                            } else {
                                t.ink_secondary
                            },
                            t.surface_hover,
                        )
                        .bg(if right_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_1()
                        .border_color(if right_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .tooltip(crate::ui::studio_tooltip(t, "Toggle Agent dock"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge
                                .update(cx, |b, cx| b.toggle_editor_right_dock(cx));
                        })),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-settings-btn",
                            t,
                            StudioIcon::Settings,
                            28.0,
                            if settings_open {
                                t.pyrite
                            } else {
                                t.ink_secondary
                            },
                            t.surface_hover,
                        )
                        .bg(if settings_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_1()
                        .border_color(if settings_open {
                            t.pyrite
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .tooltip(crate::ui::studio_tooltip(t, "Settings (Ctrl+,)"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                if b.settings_open {
                                    b.close_settings(cx);
                                } else {
                                    b.open_settings(SettingsTab::Providers, cx);
                                }
                            });
                        })),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h(px(16.0))
                            .mx(px(SPACE_HALF))
                            .bg(t.grid_major),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-win-min",
                            t,
                            StudioIcon::Minimize,
                            28.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .tooltip(crate::ui::studio_tooltip(t, "Minimize"))
                        .window_control_area(WindowControlArea::Min)
                        .on_click(|_, window, _| window.minimize_window()),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-win-max",
                            t,
                            if maximized {
                                StudioIcon::Restore
                            } else {
                                StudioIcon::Maximize
                            },
                            28.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .tooltip(crate::ui::studio_tooltip(
                            t,
                            if maximized { "Restore" } else { "Maximize" },
                        ))
                        .window_control_area(WindowControlArea::Max)
                        .on_click(|_, window, _| window.zoom_window()),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-win-close",
                            t,
                            StudioIcon::Close,
                            28.0,
                            t.ink_secondary,
                            t.err_well,
                        )
                        .tooltip(crate::ui::studio_tooltip(t, "Close editor window"))
                        .window_control_area(WindowControlArea::Close)
                        .on_click(|_, window, cx| {
                            crate::clear_editor_window_handle(cx);
                            window.remove_window();
                        }),
                    ),
            )
    }

    fn render_left_sidebar(&self, t: StudioTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (tab, width_px, changed_count) = self.bridge.read_with(cx, |b, _| {
            (
                b.editor_left_tab,
                b.editor_left_width_px,
                b.git_entries.len(),
            )
        });

        div()
            .w(px(width_px))
            .h_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Tabbed rail switching cleanly between Files & Changes
            .child(
                div()
                    .h(px(PANE_HEADER_H))
                    .flex_shrink_0()
                    .px(px(SPACE_2))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(self.left_tab_btn(
                        "left-tab-files",
                        "Files",
                        StudioIcon::Files,
                        None,
                        tab == EditorLeftTab::Files,
                        EditorLeftTab::Files,
                        t,
                        cx,
                    ))
                    .child(self.left_tab_btn(
                        "left-tab-changes",
                        "Changes",
                        StudioIcon::Diff,
                        (changed_count > 0).then_some(changed_count),
                        tab == EditorLeftTab::Changes,
                        EditorLeftTab::Changes,
                        t,
                        cx,
                    )),
            )
            .child(div().flex_1().min_h_0().w_full().child(match tab {
                EditorLeftTab::Files => self.explorer.clone().into_any_element(),
                EditorLeftTab::Changes => self.git_pane.clone().into_any_element(),
            }))
    }

    #[allow(clippy::too_many_arguments)]
    fn left_tab_btn(
        &self,
        id: &'static str,
        label: &'static str,
        icon_kind: StudioIcon,
        badge: Option<usize>,
        active: bool,
        target: EditorLeftTab,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .flex_1()
            .h(px(24.0))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(if active {
                t.elevated
            } else {
                t.surface.alpha(0.0)
            })
            .border_1()
            .border_color(if active {
                t.grid_minor
            } else {
                t.surface.alpha(0.0)
            })
            .hover(|s| s.bg(t.surface_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(SPACE_1))
            .text_size(px(TYPE_META))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if active { t.ink_bright } else { t.ink_muted })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bridge
                    .update(cx, |b, cx| b.set_editor_left_tab(target, cx));
            }))
            .child(icon(
                icon_kind,
                ICON_SM,
                if active { t.pyrite } else { t.ink_muted },
            ))
            .child(label)
            .when_some(badge, |el, n| {
                el.child(
                    div()
                        .px(px(SPACE_1))
                        .rounded(px(RADIUS_1))
                        .bg(t.tint_accent)
                        .font_family(FONT_MONO)
                        .font_features(tabular_nums())
                        .text_size(px(TYPE_BADGE))
                        .text_color(t.pyrite)
                        .child(n.to_string()),
                )
            })
            .into_any_element()
    }

    fn render_bottom_dock(&mut self, t: StudioTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (active_tab, height_px, term_count, grant_count, wf_count) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.bottom_dock_tab,
                    b.bottom_dock_height_px,
                    b.terminals.len(),
                    b.scoped_grants.len(),
                    b.workflow_runs.len() + b.workflow_approvals.len(),
                )
            });

        let dock_tab = |id: &'static str,
                        label: &'static str,
                        ic: StudioIcon,
                        tab: BottomDockTab,
                        badge: Option<usize>,
                        cx: &mut Context<Self>| {
            let active = active_tab == tab;
            div()
                .id(id)
                .h(px(22.0))
                .px(px(SPACE_2))
                .rounded(px(RADIUS_SM))
                .bg(if active {
                    t.elevated
                } else {
                    t.surface.alpha(0.0)
                })
                .border_1()
                .border_color(if active {
                    t.grid_minor
                } else {
                    t.surface.alpha(0.0)
                })
                .hover(|s| s.bg(t.surface_hover))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .text_size(px(TYPE_META))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active { t.ink_bright } else { t.ink_muted })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.bridge
                        .update(cx, |b, cx| b.open_bottom_dock_tab(tab, cx));
                    if tab == BottomDockTab::Terminal {
                        this.terminal_pane.update(cx, |t, cx| t.focus(window, cx));
                    }
                }))
                .child(icon(
                    ic,
                    ICON_SM,
                    if active { t.pyrite } else { t.ink_muted },
                ))
                .child(label)
                .when_some(badge, |el, n| {
                    el.child(
                        div()
                            .px(px(SPACE_1))
                            .rounded(px(RADIUS_1))
                            .bg(t.tint_accent)
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.pyrite)
                            .child(n.to_string()),
                    )
                })
        };

        let term_tab = dock_tab(
            "bottom-tab-terminal",
            "Terminal",
            StudioIcon::Terminal,
            BottomDockTab::Terminal,
            (term_count > 0).then_some(term_count),
            cx,
        );
        let dec_tab = dock_tab(
            "bottom-tab-decisions",
            "Decisions",
            StudioIcon::Shield,
            BottomDockTab::Decisions,
            (grant_count > 0).then_some(grant_count),
            cx,
        );
        let wf_tab = dock_tab(
            "bottom-tab-workflows",
            "Workflows",
            StudioIcon::Workflow,
            BottomDockTab::Workflows,
            (wf_count > 0).then_some(wf_count),
            cx,
        );

        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .h(px(height_px))
            .bg(t.surface)
            .border_t_1()
            .border_color(t.grid_minor)
            .child(
                div()
                    .id("editor-bottom-resize-handle")
                    .group("editor-bottom-resize-grp")
                    .w_full()
                    .h(px(7.0))
                    .my(px(-3.0))
                    .relative()
                    .flex_shrink_0()
                    .cursor_row_resize()
                    .flex()
                    .items_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                            let h = this.bridge.read(cx).bottom_dock_height_px;
                            this.resize_drag =
                                Some((ResizeDrag::Bottom, f32::from(ev.position.y), h));
                        }),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(1.0))
                            .bg(t.grid_minor)
                            .group_hover("editor-bottom-resize-grp", move |s| s.bg(t.pyrite)),
                    ),
            )
            .child(
                div()
                    .h(px(DRAWER_HEADER_H))
                    .w_full()
                    .flex_shrink_0()
                    .px(px(SPACE_2))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .child(term_tab)
                            .child(dec_tab)
                            .child(wf_tab),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-bottom-dock-close",
                            t,
                            StudioIcon::Close,
                            20.0,
                            t.ink_muted,
                            t.surface_hover,
                        )
                        .tooltip(crate::ui::studio_tooltip(t, "Close bottom dock (Ctrl+J)"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.toggle_bottom_dock(cx));
                        })),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().child(match active_tab {
                BottomDockTab::Terminal => self.terminal_pane.clone().into_any_element(),
                BottomDockTab::Decisions => self.decisions_pane.clone().into_any_element(),
                BottomDockTab::Workflows => self.workflows_pane.clone().into_any_element(),
            }))
    }

    fn render_center_workbench(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (tabs, active_tab, diff_payload, live_browser_open, bottom_dock_open) =
            self.bridge.read_with(cx, |b, _| {
                let tabs: Vec<(EditorTabKind, String, bool, bool)> = b
                    .open_tabs
                    .iter()
                    .map(|tab| match tab {
                        EditorTabKind::File(id) => {
                            let buf = b.buffer_by_id(id);
                            let label = buf
                                .map(|bf| {
                                    let p = bf.path.as_str().replace('\\', "/");
                                    p.rsplit_once('/').map(|(_, f)| f.to_string()).unwrap_or(p)
                                })
                                .unwrap_or_else(|| "Untitled".to_string());
                            let dirty = buf.is_some_and(|bf| bf.dirty);
                            (tab.clone(), label, dirty, false)
                        }
                        EditorTabKind::Diff { path, staged } => {
                            let p = path.as_str().replace('\\', "/");
                            let name = p.rsplit_once('/').map(|(_, f)| f.to_string()).unwrap_or(p);
                            let suffix = if *staged { " · S" } else { " · Δ" };
                            (tab.clone(), format!("{name}{suffix}"), false, true)
                        }
                        EditorTabKind::Binary { path, .. } => {
                            let p = path.as_str().replace('\\', "/");
                            let name = p.rsplit_once('/').map(|(_, f)| f.to_string()).unwrap_or(p);
                            (tab.clone(), name, false, false)
                        }
                    })
                    .collect();
                let diff_payload = match &b.active_tab {
                    Some(EditorTabKind::Diff { path, staged }) => {
                        let rows = b
                            .diff_for(path.as_str(), *staged)
                            .map(|d| {
                                if !d.file_diff.is_empty() || d.file_diff.truncated {
                                    flatten_file_diff(&d.file_diff)
                                } else {
                                    parse_unified_diff(&d.fallback_unified)
                                }
                            })
                            .unwrap_or_default();
                        Some((path.as_str().to_string(), *staged, rows))
                    }
                    _ => None,
                };
                (
                    tabs,
                    b.active_tab.clone(),
                    diff_payload,
                    b.live_browser_open,
                    b.bottom_dock_open,
                )
            });

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(t.well)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Tab strip
            .when(!tabs.is_empty(), |col| {
                col.child(
                    div()
                        .id("editor-tab-strip")
                        .h(px(34.0))
                        .w_full()
                        .flex_shrink_0()
                        .bg(t.surface)
                        .border_b_1()
                        .border_color(t.grid_major)
                        .flex()
                        .items_center()
                        .overflow_x_scroll()
                        .children(tabs.into_iter().enumerate().map(
                            |(idx, (tab, label, dirty, is_diff))| {
                                let is_active = active_tab.as_ref() == Some(&tab);
                                let tab_select = tab.clone();
                                let tab_close = tab.clone();
                                div()
                                    .id(("editor-tab", idx))
                                    .relative()
                                    .h_full()
                                    .px(px(SPACE_3))
                                    .bg(if is_active { t.well } else { t.surface })
                                    .border_r_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| {
                                        s.bg(if is_active { t.well } else { t.surface_hover })
                                    })
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .flex_shrink_0()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.set_active_tab(tab_select.clone(), cx);
                                        });
                                        if matches!(tab_select, EditorTabKind::File(_)) {
                                            this.code_editor
                                                .update(cx, |ed, cx| ed.focus(window, cx));
                                        }
                                    }))
                                    .when(is_active, |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .top_0()
                                                .h(px(2.0))
                                                .bg(t.pyrite),
                                        )
                                    })
                                    .child(icon(
                                        if is_diff {
                                            StudioIcon::Diff
                                        } else {
                                            StudioIcon::File
                                        },
                                        ICON_SM,
                                        if is_active { t.pyrite } else { t.ink_muted },
                                    ))
                                    .child(
                                        div()
                                            .max_w(px(220.0))
                                            .min_w_0()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .text_color(if is_active {
                                                t.ink_bright
                                            } else {
                                                t.ink_secondary
                                            })
                                            .child(label),
                                    )
                                    .when(dirty, |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(px(RADIUS_PILL))
                                                .bg(t.warn),
                                        )
                                    })
                                    .child(
                                        StudioButton::icon_only(
                                            ("editor-tab-close", idx),
                                            t,
                                            StudioIcon::Close,
                                            20.0,
                                            t.ink_muted,
                                            t.surface_active,
                                        )
                                        .tooltip(crate::ui::studio_tooltip(t, "Close tab (Ctrl+W)"))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.bridge.update(cx, |b, cx| {
                                                    b.close_tab(&tab_close, cx);
                                                });
                                            }),
                                        ),
                                    )
                            },
                        )),
                )
            })
            // Active editor / diff / lazy live browser / empty state
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(if live_browser_open {
                        self.live_browser.clone().into_any_element()
                    } else {
                        match active_tab {
                            Some(EditorTabKind::File(_)) => {
                                self.code_editor.clone().into_any_element()
                            }
                            Some(EditorTabKind::Diff { .. }) => {
                                if let Some((path, staged, rows)) = diff_payload {
                                    render_diff_panel(
                                        "editor-diff-view",
                                        &path,
                                        staged,
                                        rows,
                                        t,
                                        None,
                                    )
                                } else {
                                    StudioEmptyState::render(
                                        t,
                                        StudioIcon::Diff,
                                        "No diff loaded",
                                        "Select a modified file in Changes to inspect its diff.",
                                        None,
                                    )
                                    .into_any_element()
                                }
                            }
                            Some(EditorTabKind::Binary {
                                path,
                                size_bytes,
                                file_type,
                            }) => {
                                let p = path.as_str().replace('\\', "/");
                                let file_name = p
                                    .rsplit_once('/')
                                    .map(|(_, f)| f.to_string())
                                    .unwrap_or_else(|| p.clone());
                                let abs_path = self
                                    .bridge
                                    .read(cx)
                                    .workspace_root()
                                    .map(|root| std::path::PathBuf::from(root).join(&p));
                                let detail =
                                    format!("{file_type} · {}", format_file_size_bytes(size_bytes));
                                div()
                                    .id("editor-binary-preview-card")
                                    .size_full()
                                    .bg(t.well)
                                    .child(StudioEmptyState::render(
                                        t,
                                        StudioIcon::File,
                                        file_name,
                                        detail,
                                        abs_path.map(|abs| {
                                            StudioButton::new(
                                                "editor-binary-open-external",
                                                "Open externally",
                                                t,
                                                ButtonVariant::Hairline,
                                                Some(StudioIcon::PopOut),
                                                false,
                                            )
                                            .on_click(move |_, _, _| {
                                                open_file_externally(&abs);
                                            })
                                            .into_any_element()
                                        }),
                                    ))
                                    .into_any_element()
                            }
                            None => StudioEmptyState::render(
                                t,
                                StudioIcon::Code,
                                "Editor",
                                EDITOR_EMPTY_SUBTITLE,
                                Some(
                                    StudioButton::new(
                                        "editor-empty-quick-open-btn",
                                        "Quick Open (Ctrl+P)",
                                        t,
                                        ButtonVariant::Hairline,
                                        Some(StudioIcon::Search),
                                        false,
                                    )
                                    .tooltip(crate::ui::studio_tooltip(t, "Quick Open (Ctrl+P)"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.bridge.update(cx, |b, cx| b.toggle_quick_open(cx));
                                        if this.bridge.read(cx).quick_open_visible {
                                            this.quick_open
                                                .update(cx, |q, cx| q.focus_input(window, cx));
                                        }
                                    }))
                                    .into_any_element(),
                                ),
                            )
                            .into_any_element(),
                        }
                    }),
            )
            .when(bottom_dock_open, |col| {
                col.child(self.render_bottom_dock(t, cx))
            })
    }
}

impl Focusable for EditorWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for EditorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
    }
}
