#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_shell;
mod code_editor;
mod command_palette;
mod composer;
mod decisions_pane;
mod diff_view;
mod editor_window;
mod explorer_pane;
mod file_attachments;
mod file_preview_pane;
mod git_pane;
mod image_attachments;
mod image_preview_window;
mod inspector_pane;
mod live_browser;
mod markdown;
mod media_preview;
mod perf;
mod question_card;
mod runtime_bridge;
mod settings_modal;
mod sidebar;
mod sound;
mod stream_pacer;
mod terminal_pane;
mod theme;
mod titlebar;
mod toasts;
mod transcript;
mod ui;
mod updates;
mod workflows_pane;

pub(crate) use app_shell::{apply_window_icon, ensure_registry};
pub use app_shell::{
    clear_agents_window_handle, clear_editor_window_handle, open_or_focus_agents_window,
    open_or_focus_editor_window, remove_preview_window_handle, WindowRegistry,
};

#[cfg(test)]
pub(crate) use app_shell::{register_global_keybindings, AgentsWindow};

fn main() {
    app_shell::run();
}
