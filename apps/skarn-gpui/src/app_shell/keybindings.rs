use gpui::{actions, App, KeyBinding};

use crate::{
    code_editor, command_palette, composer, editor_window, explorer_pane, image_preview_window,
    terminal_pane, transcript, ui,
};

actions!(
    agents_workspace,
    [
        NewSession,
        OpenFolder,
        ToggleSidebar,
        ToggleInspector,
        ToggleInspectorTerminal,
        CycleViewMode,
        OpenSettings,
        CloseSettings,
        OpenQuickOpen,
        OpenCommandPalette,
        OpenTranscriptSearch,
        ToggleWorkModeGlobal
    ]
);

pub(crate) fn register_global_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewSession, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-shift-o", OpenFolder, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-shift-i", ToggleInspector, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-`", ToggleInspectorTerminal, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-p", OpenQuickOpen, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-o", CycleViewMode, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-k", OpenCommandPalette, Some("AgentsWorkspace")),
        KeyBinding::new("ctrl-f", OpenTranscriptSearch, Some("AgentsWorkspace")),
        KeyBinding::new("shift-tab", ToggleWorkModeGlobal, Some("AgentsWorkspace")),
        KeyBinding::new("escape", CloseSettings, Some("AgentsWorkspace")),
    ]);
    command_palette::register_command_palette_keybindings(cx);
    transcript::register_transcript_keybindings(cx);
    composer::register_keybindings(cx);
    image_preview_window::register_keybindings(cx);
    code_editor::register_editor_keybindings(cx);
    editor_window::register_editor_window_keybindings(cx);
    explorer_pane::register_quick_open_keybindings(cx);
    terminal_pane::register_terminal_keybindings(cx);
    ui::primitives::register_input_keybindings(cx);
    ui::context_menu::register_context_menu_keybindings(cx);
}
