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
    actions, canvas, div, prelude::*, px, AnyElement, App, Context, Entity, FocusHandle, Focusable,
    FontWeight, KeyBinding, MouseButton, MouseMoveEvent, MouseUpEvent, Render, Task, Window,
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
use crate::image_preview_window::open_image_preview_window;
use crate::live_browser::LiveBrowserView;
use crate::media_preview::{
    drop_render_image, is_image_preview_path, is_pdf_path, load_decoded_image_from_path,
    render_binary_or_pdf_card, render_inline_image_surface, BoundedMediaImageCache,
    DecodedMediaImage, PdfWebViewHost, PREVIEW_IMAGE_CACHE_CAPACITY, PREVIEW_MAX_EDGE_PX,
};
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
    context_menu::{open_file_externally, reveal_in_file_explorer},
    icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioEmptyState, StudioIcon,
    ICON_LG, ICON_SM,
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
            focus_handle: cx.focus_handle(),
        };
        view.sync_active_binary_media(cx);
        view
    }

    fn resolve_active_binary_abs(
        bridge: &Entity<RuntimeBridge>,
        rel_path: &str,
        cx: &App,
    ) -> Option<std::path::PathBuf> {
        let root = bridge.read(cx).workspace_root()?.to_string();
        let root_canon = std::fs::canonicalize(&root).ok()?;
        let target_canon = std::fs::canonicalize(root_canon.join(rel_path)).ok()?;
        (target_canon.starts_with(&root_canon) && target_canon.is_file()).then_some(target_canon)
    }

    fn drop_active_binary_image(&mut self, cx: &mut Context<Self>) {
        if let Some(old) = self.binary_image_data.take() {
            drop_render_image(old.render_image, cx);
        }
    }

    fn sync_active_binary_media(&mut self, cx: &mut Context<Self>) {
        let (active_binary, open_binary_paths) = self.bridge.read_with(cx, |b, _| {
            let active = match &b.active_tab {
                Some(EditorTabKind::Binary { path, .. }) => Some(path.as_str().replace('\\', "/")),
                _ => None,
            };
            let open_set: std::collections::HashSet<String> = b
                .open_tabs
                .iter()
                .filter_map(|tab| match tab {
                    EditorTabKind::Binary { path, .. } => Some(path.as_str().replace('\\', "/")),
                    _ => None,
                })
                .collect();
            (active, open_set)
        });
        let evicted_closed = self
            .binary_image_cache
            .retain_and_take_evicted(|key| open_binary_paths.contains(key));
        for (_, old) in evicted_closed {
            drop_render_image(old.render_image, cx);
        }
        let Some(rel) = active_binary else {
            self.binary_image_path = None;
            self.drop_active_binary_image(cx);
            self.binary_image_error = None;
            self.binary_image_gen = self.binary_image_gen.wrapping_add(1);
            self._binary_image_task = Task::ready(());
            self.pdf_host = None;
            self.last_pdf_rect = None;
            self.pdf_init_error = None;
            return;
        };
        if is_pdf_path(&rel) {
            self.binary_image_path = None;
            self.drop_active_binary_image(cx);
            self.binary_image_error = None;
            self.binary_image_gen = self.binary_image_gen.wrapping_add(1);
            self._binary_image_task = Task::ready(());
            let abs = Self::resolve_active_binary_abs(&self.bridge, &rel, cx);
            if self.pdf_host.as_ref().map(|h| &h.abs_path) != abs.as_ref() {
                self.pdf_host = None;
                self.last_pdf_rect = None;
                self.pdf_init_error = None;
            }
            return;
        }
        self.pdf_host = None;
        self.last_pdf_rect = None;
        self.pdf_init_error = None;
        if !is_image_preview_path(&rel) {
            self.binary_image_path = None;
            self.drop_active_binary_image(cx);
            self.binary_image_error = None;
            self.binary_image_gen = self.binary_image_gen.wrapping_add(1);
            self._binary_image_task = Task::ready(());
            return;
        }
        let Some(abs) = Self::resolve_active_binary_abs(&self.bridge, &rel, cx) else {
            self.binary_image_path = None;
            self.drop_active_binary_image(cx);
            self.binary_image_error = Some("File is unavailable or outside workspace.".to_string());
            return;
        };
        if self.binary_image_path.as_ref() == Some(&abs) && self.binary_image_data.is_some() {
            return;
        }
        if let Some(cached) = self.binary_image_cache.get_touch(&rel).cloned() {
            self.binary_image_path = Some(abs);
            self.drop_active_binary_image(cx);
            self.binary_image_data = Some(cached);
            self.binary_image_error = None;
            return;
        }
        self.binary_image_path = Some(abs.clone());
        self.drop_active_binary_image(cx);
        self.binary_image_error = None;
        self.binary_image_gen = self.binary_image_gen.wrapping_add(1);
        let gen = self.binary_image_gen;
        let seed = format!("editor-img-{}", rel);
        let rel_for_cache = rel;
        let task = cx
            .background_executor()
            .spawn(async move { load_decoded_image_from_path(&abs, &seed, PREVIEW_MAX_EDGE_PX) });
        self._binary_image_task = cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.binary_image_gen != gen {
                    if let Ok(stale) = outcome {
                        drop_render_image(stale.render_image, cx);
                    }
                    return;
                }
                match outcome {
                    Ok(data) => {
                        let evicted = view.binary_image_cache.insert(rel_for_cache, data.clone());
                        for (_, old) in evicted {
                            drop_render_image(old.render_image, cx);
                        }
                        view.drop_active_binary_image(cx);
                        view.binary_image_data = Some(data);
                        view.binary_image_error = None;
                    }
                    Err(err) => {
                        view.drop_active_binary_image(cx);
                        view.binary_image_error = Some(err);
                    }
                }
                cx.notify();
            });
        });
    }

    fn ensure_pdf_host_for_slot(
        &mut self,
        abs_path: &std::path::Path,
        slot: (f32, f32, f32, f32),
        window: &mut Window,
    ) {
        if self.pdf_init_error.is_some() {
            return;
        }
        if let Some(host) = &self.pdf_host {
            if host.abs_path == abs_path {
                let changed = self.last_pdf_rect.is_none_or(|prev| {
                    (slot.0 - prev.0).abs() >= 1.5
                        || (slot.1 - prev.1).abs() >= 1.5
                        || (slot.2 - prev.2).abs() >= 1.5
                        || (slot.3 - prev.3).abs() >= 1.5
                });
                if changed {
                    host.set_bounds(slot);
                    self.last_pdf_rect = Some(slot);
                }
                return;
            }
            self.pdf_host = None;
            self.last_pdf_rect = None;
        }
        match PdfWebViewHost::create(window, abs_path, slot) {
            Ok(host) => {
                self.last_pdf_rect = Some(slot);
                self.pdf_host = Some(host);
            }
            Err(err) => {
                self.pdf_init_error = Some(err);
            }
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
                                let abs_path =
                                    Self::resolve_active_binary_abs(&self.bridge, &p, cx);
                                if is_image_preview_path(&p) {
                                    if let (Some(abs), Some(data)) =
                                        (abs_path.clone(), self.binary_image_data.clone())
                                    {
                                        let bridge_for_pop = self.bridge.clone();
                                        let pop_data = data.to_preview_data();
                                        render_inline_image_surface(
                                            "editor-binary",
                                            &data,
                                            abs,
                                            t,
                                            move |_, cx| {
                                                open_image_preview_window(
                                                    pop_data.clone(),
                                                    bridge_for_pop.clone(),
                                                    cx,
                                                );
                                            },
                                        )
                                    } else {
                                        let subtitle = self
                                            .binary_image_error
                                            .clone()
                                            .unwrap_or_else(|| "Loading image…".to_string());
                                        render_binary_or_pdf_card(
                                            "editor-binary-img-fallback",
                                            file_name,
                                            &file_type,
                                            size_bytes,
                                            abs_path,
                                            Some(subtitle),
                                            t,
                                        )
                                    }
                                } else if is_pdf_path(&p) {
                                    let show_pdf = self.bridge.read_with(cx, |b, _| {
                                        !b.live_browser_open
                                            && !b.settings_open
                                            && !b.command_palette_open
                                            && !b.quick_open_visible
                                    });
                                    let pdf_area = if show_pdf
                                        && cfg!(all(windows, not(test)))
                                        && self.pdf_init_error.is_none()
                                        && abs_path.is_some()
                                    {
                                        let abs_for_slot = abs_path.clone().expect("checked");
                                        let weak_self = cx.entity().downgrade();
                                        let slot_probe = canvas(
                                            move |bounds, window, cx| {
                                                let x = f32::from(bounds.origin.x);
                                                let y = f32::from(bounds.origin.y);
                                                let w = f32::from(bounds.size.width);
                                                let h = f32::from(bounds.size.height);
                                                if w > 40.0 && h > 40.0 {
                                                    let path = abs_for_slot.clone();
                                                    let _ = weak_self.update(cx, |this, _| {
                                                        this.ensure_pdf_host_for_slot(
                                                            &path,
                                                            (x, y, w, h),
                                                            window,
                                                        );
                                                    });
                                                }
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full();
                                        div()
                                            .id("editor-binary-pdf-host")
                                            .relative()
                                            .flex_1()
                                            .min_h_0()
                                            .w_full()
                                            .bg(t.well)
                                            .child(slot_probe)
                                            .into_any_element()
                                    } else {
                                        render_binary_or_pdf_card(
                                            "editor-binary-pdf",
                                            file_name.clone(),
                                            &file_type,
                                            size_bytes,
                                            abs_path.clone(),
                                            self.pdf_init_error.clone(),
                                            t,
                                        )
                                    };
                                    let footer = div()
                                        .w_full()
                                        .flex_shrink_0()
                                        .px(px(SPACE_3))
                                        .py(px(SPACE_2))
                                        .border_t_1()
                                        .border_color(t.grid_minor)
                                        .bg(t.surface)
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .font_features(tabular_nums())
                                                .text_size(px(TYPE_META))
                                                .text_color(t.ink_muted)
                                                .child(format!(
                                                    "PDF · {file_name} · {}",
                                                    format_file_size_bytes(size_bytes)
                                                )),
                                        )
                                        .when_some(abs_path, |bar, abs| {
                                            let abs_reveal = abs.clone();
                                            let abs_ext = abs;
                                            bar.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(SPACE_1))
                                                    .child(
                                                        StudioButton::new(
                                                            "editor-pdf-reveal",
                                                            "Reveal",
                                                            t,
                                                            ButtonVariant::Ghost,
                                                            Some(StudioIcon::Folder),
                                                            false,
                                                        )
                                                        .h(px(22.0))
                                                        .px(px(SPACE_2))
                                                        .text_size(px(TYPE_BADGE))
                                                        .on_click(move |_, _, _| {
                                                            reveal_in_file_explorer(&abs_reveal);
                                                        }),
                                                    )
                                                    .child(
                                                        StudioButton::new(
                                                            "editor-pdf-external",
                                                            "Open externally",
                                                            t,
                                                            ButtonVariant::Hairline,
                                                            Some(StudioIcon::PopOut),
                                                            false,
                                                        )
                                                        .h(px(22.0))
                                                        .px(px(SPACE_2))
                                                        .text_size(px(TYPE_BADGE))
                                                        .on_click(move |_, _, _| {
                                                            open_file_externally(&abs_ext);
                                                        }),
                                                    ),
                                            )
                                        });
                                    div()
                                        .id("editor-binary-pdf-root")
                                        .size_full()
                                        .flex()
                                        .flex_col()
                                        .bg(t.well)
                                        .child(pdf_area)
                                        .child(footer)
                                        .into_any_element()
                                } else {
                                    render_binary_or_pdf_card(
                                        "editor-binary-preview",
                                        file_name,
                                        &file_type,
                                        size_bytes,
                                        abs_path,
                                        None,
                                        t,
                                    )
                                }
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
