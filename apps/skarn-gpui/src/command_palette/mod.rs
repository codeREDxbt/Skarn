//! Studio v3 Unified Command Palette (`Ctrl+K`).
//!
//! Works identically across both `AgentsWindow` and `EditorWindow`, sharing the
//! single `Entity<RuntimeBridge>`. Uses `StudioModal` + `StudioTextInput` with
//! matte surfaces, `1px` hairlines, monochrome `ui/icons.rs` SVGs, and
//! right-aligned `CommitMono` shortcut hints.
//!
//! Unified fuzzy search spans:
//! - Sessions (switch + New Session)
//! - Recent Workspaces / Open Folder / Close Project
//! - Workspace Files
//! - Themes (`Basalt Dark`, `Alabaster Daylight`, `Cordierite Galaxy`)
//! - View Modes (`Normal`, `Thinking`, `Verbose`, `Summary`)
//! - Toggle Panels (Inspector, Sidebar, Terminal, Decisions, Workflows, Live Browser, Agent Dock, Peer Window, Settings)
//! - Workflows

mod items;
mod render;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use gpui::{
    actions, App, AppContext, Context, Entity, FocusHandle, KeyBinding, PathPromptOptions,
    ScrollStrategy, UniformListScrollHandle, Window,
};

use crate::runtime_bridge::{BottomDockTab, RuntimeBridge, SettingsTab};
use crate::ui::StudioTextInput;
use crate::{open_or_focus_agents_window, open_or_focus_editor_window};

#[cfg(test)]
pub use self::items::fuzzy_score;
use self::items::{collect_palette_items_without_files, collect_workspace_file_palette_items};
pub use self::items::{filter_palette_items, PaletteAction, PaletteItem};

actions!(
    command_palette,
    [PaletteUp, PaletteDown, PaletteAccept, PaletteCancel]
);

pub fn register_command_palette_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", PaletteUp, Some("CommandPaletteModal")),
        KeyBinding::new("down", PaletteDown, Some("CommandPaletteModal")),
        KeyBinding::new("enter", PaletteAccept, Some("CommandPaletteModal")),
        KeyBinding::new("escape", PaletteCancel, Some("CommandPaletteModal")),
    ]);
}

pub type PaletteDismissCallback = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Fuzzy Unified Command Palette (`Ctrl+K`) modal shared by `AgentsWindow` and `EditorWindow`.
pub struct CommandPaletteModal {
    pub(super) bridge: Entity<RuntimeBridge>,
    in_editor: bool,
    pub(super) input: Entity<StudioTextInput>,
    query: String,
    pub(super) selected_idx: usize,
    pub(super) scroll_handle: UniformListScrollHandle,
    cached_tree_rev: std::cell::Cell<Option<u64>>,
    cached_file_items: std::cell::RefCell<Vec<PaletteItem>>,
    pub(super) focus_handle: FocusHandle,
    pub(super) on_dismiss: Option<PaletteDismissCallback>,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl CommandPaletteModal {
    pub fn new(
        bridge: Entity<RuntimeBridge>,
        in_editor: bool,
        on_dismiss: Option<PaletteDismissCallback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = bridge.read(cx).theme();
        let this_weak = cx.entity().downgrade();
        let input = cx.new(|cx| {
            StudioTextInput::new(
                "command-palette-input",
                "Type a command, session, file, theme, or workflow…",
                t,
                cx,
            )
            .with_monospace(true)
            .on_change({
                let weak = this_weak.clone();
                move |val, _, cx| {
                    let _ = weak.update(cx, |m, cx| {
                        m.query = val.to_string();
                        m.selected_idx = 0;
                        cx.notify();
                    });
                }
            })
            .on_submit({
                let weak = this_weak.clone();
                move |_, window, cx| {
                    let _ = weak.update(cx, |m, cx| {
                        m.accept_selected(window, cx);
                    });
                }
            })
            .on_cancel({
                let weak = this_weak.clone();
                move |window, cx| {
                    let _ = weak.update(cx, |m, cx| {
                        m.close_and_restore(window, cx);
                    });
                }
            })
        });

        let (initial_key, initial_theme_variant) = bridge.read_with(cx, |b, _| {
            (b.command_palette_observer_key(), b.theme_variant)
        });
        cx.observe(&bridge, |this, b, cx| {
            let (key, t) = b.read_with(cx, |br, _| (br.command_palette_observer_key(), br.theme()));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.input.update(cx, |inp, cx| inp.set_theme(t, cx));
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            in_editor,
            input,
            query: String::new(),
            selected_idx: 0,
            scroll_handle: UniformListScrollHandle::new(),
            cached_tree_rev: std::cell::Cell::new(None),
            cached_file_items: std::cell::RefCell::new(Vec::new()),
            focus_handle: cx.focus_handle(),
            on_dismiss,
            last_observer_key: initial_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.clear();
        self.selected_idx = 0;
        self.input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    pub fn filtered_items(&self, cx: &App) -> Vec<PaletteItem> {
        let b = self.bridge.read(cx);
        let rev = b.file_tree_revision;
        if self.cached_tree_rev.get() != Some(rev) {
            *self.cached_file_items.borrow_mut() = collect_workspace_file_palette_items(b);
            self.cached_tree_rev.set(Some(rev));
        }
        let mut all = collect_palette_items_without_files(b, self.in_editor);
        all.extend(self.cached_file_items.borrow().iter().cloned());
        filter_palette_items(all, &self.query)
    }

    pub(super) fn close_and_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| b.close_command_palette(cx));
        if let Some(cb) = &self.on_dismiss {
            cb(window, cx);
        }
    }

    pub fn execute_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_editor = self.in_editor;
        let bridge_clone = self.bridge.clone();
        self.bridge.update(cx, |b, cx| {
            b.close_command_palette(cx);
            match action.clone() {
                PaletteAction::NewSession => b.new_session(cx),
                PaletteAction::SwitchSession(sid) => b.switch_session(sid, cx),
                PaletteAction::ToggleWorkMode => b.toggle_work_mode(cx),
                PaletteAction::OpenFolderDialog => {}
                PaletteAction::OpenFolderAt(path) => b.open_folder_at(path, cx),
                PaletteAction::CloseProject => b.close_folder(cx),
                PaletteAction::OpenFile(rel) => {
                    if in_editor {
                        b.open_file_tab(&rel, cx);
                    } else {
                        b.open_file_preview(
                            &rel,
                            false,
                            crate::runtime_bridge::FilePreviewMode::Preview,
                            cx,
                        );
                    }
                }
                PaletteAction::SetTheme(variant) => b.set_theme(variant, cx),
                PaletteAction::SetViewMode(mode) => b.set_view_mode(mode, cx),
                PaletteAction::ToggleSidebar => {
                    if in_editor {
                        b.toggle_editor_left_sidebar(cx);
                    } else {
                        b.toggle_sidebar(cx);
                    }
                }
                PaletteAction::ToggleInspector => {
                    if in_editor {
                        if b.editor_left_sidebar_open
                            && b.editor_left_tab == crate::runtime_bridge::EditorLeftTab::Changes
                        {
                            b.toggle_editor_left_sidebar(cx);
                        } else {
                            b.set_editor_left_tab(
                                crate::runtime_bridge::EditorLeftTab::Changes,
                                cx,
                            );
                        }
                    } else {
                        b.toggle_agents_changes(cx);
                    }
                }
                PaletteAction::ToggleTerminal => {
                    if in_editor {
                        if b.bottom_dock_open && b.bottom_dock_tab == BottomDockTab::Terminal {
                            b.toggle_bottom_dock(cx);
                        } else {
                            b.open_bottom_dock_tab(BottomDockTab::Terminal, cx);
                        }
                    } else {
                        b.toggle_inspector_terminal(cx);
                    }
                }
                PaletteAction::OpenDecisions => {
                    if in_editor {
                        b.open_bottom_dock_tab(BottomDockTab::Decisions, cx);
                    } else {
                        b.open_agents_decisions(cx);
                    }
                }
                PaletteAction::OpenWorkflows => {
                    if in_editor {
                        b.open_bottom_dock_tab(BottomDockTab::Workflows, cx);
                    } else {
                        b.open_agents_workflows(cx);
                    }
                }
                PaletteAction::ToggleLiveBrowser => b.toggle_live_browser(cx),
                PaletteAction::ToggleAgentDock => b.toggle_editor_right_dock(cx),
                PaletteAction::ToggleFrameTimingHud => b.toggle_frame_timing_hud(cx),
                PaletteAction::OpenPeerWindow => {}
                PaletteAction::OpenSettings => b.open_settings(SettingsTab::Providers, cx),
                PaletteAction::SelectWorkflow(run_id) => {
                    b.select_workflow_run(run_id, cx);
                    if in_editor {
                        b.open_bottom_dock_tab(BottomDockTab::Workflows, cx);
                    } else {
                        b.open_agents_workflows(cx);
                    }
                }
            }
        });

        match action {
            PaletteAction::OpenFolderDialog => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Open Folder".into()),
                });
                let bridge = bridge_clone;
                cx.spawn(async move |_, cx| {
                    if let Ok(Ok(Some(paths))) = rx.await {
                        if let Some(dir) = paths.into_iter().next() {
                            let path_str = dir.to_string_lossy().into_owned();
                            cx.update(|cx| {
                                bridge.update(cx, |b, cx| b.open_folder_at(path_str, cx));
                            });
                        }
                    }
                })
                .detach();
            }
            PaletteAction::OpenPeerWindow => {
                if in_editor {
                    open_or_focus_agents_window(bridge_clone, cx);
                } else {
                    open_or_focus_editor_window(bridge_clone, cx);
                }
            }
            PaletteAction::ToggleLiveBrowser if !in_editor => {
                open_or_focus_editor_window(bridge_clone, cx);
            }
            _ => {
                if let Some(cb) = &self.on_dismiss {
                    cb(window, cx);
                }
            }
        }
    }

    pub fn accept_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.filtered_items(cx);
        if let Some(item) = items.get(self.selected_idx).or_else(|| items.first()) {
            let action = item.action.clone();
            self.execute_action(action, window, cx);
        } else {
            self.close_and_restore(window, cx);
        }
    }

    pub(super) fn on_up(&mut self, _: &PaletteUp, _window: &mut Window, cx: &mut Context<Self>) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
        self.scroll_handle
            .scroll_to_item(self.selected_idx, ScrollStrategy::Nearest);
        cx.notify();
    }

    pub(super) fn on_down(
        &mut self,
        _: &PaletteDown,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.filtered_items(cx).len();
        if len > 0 {
            self.selected_idx = (self.selected_idx + 1).min(len - 1);
            self.scroll_handle
                .scroll_to_item(self.selected_idx, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    pub(super) fn on_accept(
        &mut self,
        _: &PaletteAccept,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.accept_selected(window, cx);
    }

    pub(super) fn on_cancel(
        &mut self,
        _: &PaletteCancel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_and_restore(window, cx);
    }
}
