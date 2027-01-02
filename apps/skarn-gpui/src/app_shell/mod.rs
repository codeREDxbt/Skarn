use std::sync::Arc;

use gpui::App;
use gpui_platform::application;
use skarn_runtime::SkarnRuntime;

use crate::runtime_bridge::StartupSurface;
use crate::theme;
use crate::ui::StudioAssetSource;

mod agents_overlays;
mod agents_window;
mod keybindings;
mod window_shell;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub use agents_window::AgentsWindow;
pub(crate) use window_shell::{apply_window_icon, ensure_registry};
pub use window_shell::{
    clear_agents_window_handle, clear_editor_window_handle, open_agents_window_for_startup,
    open_editor_window_for_startup, open_or_focus_agents_window, open_or_focus_editor_window,
    remove_preview_window_handle, WindowRegistry,
};

use window_shell::{init_app_globals, AppServices};

#[cfg(test)]
pub(crate) use keybindings::register_global_keybindings;
#[cfg(not(test))]
use keybindings::register_global_keybindings;

pub(crate) fn run() {
    skarn_runtime::crash_log::install_panic_hook();
    let (cli_surface, cli_workspace) = StartupSurface::parse_cli_args(std::env::args().skip(1));

    application()
        .with_assets(StudioAssetSource)
        .run(move |cx: &mut App| {
            // Match the Start Menu shortcut's AppUserModelID in installer/skarn.iss
            // so Windows 11 taskbar identity and icon grouping resolve cleanly.
            cx.set_app_identity("app.skarn.gpui", "Skarn");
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
            if let Some(ws_path) = cli_workspace {
                bridge.update(cx, |b, cx| b.open_folder_at(ws_path, cx));
            }
            let target = cli_surface.unwrap_or_else(|| bridge.read(cx).preferred_startup_surface());
            match target {
                StartupSurface::Agents => open_agents_window_for_startup(bridge, cx),
                StartupSurface::Editor => open_editor_window_for_startup(bridge, cx),
                StartupSurface::Both => {
                    open_agents_window_for_startup(bridge.clone(), cx);
                    open_or_focus_editor_window(bridge, cx);
                }
            }

            cx.activate(true);
        });
}
