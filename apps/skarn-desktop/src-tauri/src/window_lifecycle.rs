//! Peer window lifecycle, startup surface resolution, CLI overrides, and system tray management.

use crate::state::{CloseOutcome, DesktopState};
use skarn_protocol::{ProtocolErrorDto, StartupMode};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use tauri::Manager;

pub const EDITOR_LABEL: &str = "main";
pub const AGENTS_LABEL: &str = crate::agents_window::LABEL;
pub const TRAY_ID: &str = "skarn-tray";

#[cfg(not(test))]
const TRAY_MENU_OPEN_AGENTS: &str = "tray-open-agents";
#[cfg(not(test))]
const TRAY_MENU_OPEN_EDITOR: &str = "tray-open-editor";
#[cfg(not(test))]
const TRAY_MENU_QUIT: &str = "tray-quit";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppSurface {
    Editor,
    Agents,
}

impl AppSurface {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Agents => "agents",
        }
    }

    pub fn from_persisted(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("agents") {
            Self::Agents
        } else {
            Self::Editor
        }
    }
}

#[derive(Default)]
pub struct WindowLifecycleState {
    explicit_quit: AtomicBool,
    editor_opening: Mutex<()>,
}

impl WindowLifecycleState {
    pub fn is_explicit_quit(&self) -> bool {
        self.explicit_quit.load(Ordering::SeqCst)
    }

    pub fn set_explicit_quit(&self, value: bool) {
        self.explicit_quit.store(value, Ordering::SeqCst);
    }
}

/// Parse `--agents` or `--editor` launch flags from CLI arguments (excluding argv[0]).
/// If both appear, the last flag wins; parsing stops at `--`.
pub fn parse_cli_surface_override<I, S>(args: I) -> Option<AppSurface>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut resolved = None;
    for arg in args {
        let arg = arg.as_ref();
        if arg == "--" {
            break;
        }
        match arg {
            "--agents" => resolved = Some(AppSurface::Agents),
            "--editor" => resolved = Some(AppSurface::Editor),
            _ => {}
        }
    }
    resolved
}

/// Resolve which peer surface should open on initial launch.
pub fn resolve_launch_surface(
    startup_mode: StartupMode,
    last_active_surface: &str,
    cli_override: Option<AppSurface>,
) -> AppSurface {
    if let Some(surface) = cli_override {
        return surface;
    }
    match startup_mode {
        StartupMode::AgentsStandalone => AppSurface::Agents,
        StartupMode::EditorSplit => AppSurface::Editor,
        StartupMode::RestoreLast => AppSurface::from_persisted(last_active_surface),
    }
}

/// Determine whether closing `closing` should exit the app process.
///
/// Peer close semantics:
/// - Closing one surface while the other surface is open never exits.
/// - Closing the last open surface exits only when `keep_running_in_tray == false`.
pub fn should_exit_on_window_close(
    closing: AppSurface,
    editor_open: bool,
    agents_open: bool,
    keep_running_in_tray: bool,
) -> bool {
    let remaining_peer_open = match closing {
        AppSurface::Editor => agents_open,
        AppSurface::Agents => editor_open,
    };
    !remaining_peer_open && !keep_running_in_tray
}

/// Resolve which surface a single-instance relaunch should open or focus.
pub fn resolve_single_instance_surface(
    cli_override: Option<AppSurface>,
    editor_open: bool,
    agents_open: bool,
    startup_mode: StartupMode,
    last_active_surface: &str,
) -> AppSurface {
    if let Some(surface) = cli_override {
        return surface;
    }
    match (editor_open, agents_open) {
        (true, false) => AppSurface::Editor,
        (false, true) => AppSurface::Agents,
        (true, true) => AppSurface::from_persisted(last_active_surface),
        (false, false) => resolve_launch_surface(startup_mode, last_active_surface, None),
    }
}

fn lifecycle_error(code: &str, message: impl Into<String>) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: code.into(),
        message: message.into(),
        retryable: true,
        ..Default::default()
    }
}

pub fn focus_webview_window<R: tauri::Runtime>(
    window: &tauri::WebviewWindow<R>,
) -> Result<(), ProtocolErrorDto> {
    window
        .unminimize()
        .and_then(|_| window.show())
        .and_then(|_| window.set_focus())
        .map_err(|cause| lifecycle_error("window_failed", cause.to_string()))
}

/// Resolve the application icon for windows and the system tray, preferring
/// the runtime resource icon and falling back to the embedded PNG asset.
pub fn resolve_app_icon<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Option<tauri::image::Image<'static>> {
    app.default_window_icon()
        .cloned()
        .map(tauri::image::Image::to_owned)
        .or_else(|| tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png")).ok())
}

/// Create or focus the Code Editor peer window (`"main"`).
pub fn ensure_editor_window<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<tauri::WebviewWindow<R>, ProtocolErrorDto> {
    if let Some(lifecycle) = app.try_state::<WindowLifecycleState>() {
        if lifecycle.is_explicit_quit() {
            return Err(lifecycle_error("app_closing", "Skarn is shutting down."));
        }
    }
    let lifecycle_guard = app.try_state::<WindowLifecycleState>();
    let _opening = lifecycle_guard.as_ref().map(|state| {
        state
            .editor_opening
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    });

    if let Some(existing) = app.get_webview_window(EDITOR_LABEL) {
        focus_webview_window(&existing)?;
        return Ok(existing);
    }

    if let Some(agents_state) = app.try_state::<crate::agents_window::AgentsWindowState>() {
        agents_state.cancel_main_close();
    }

    #[cfg(debug_assertions)]
    let webview_url = tauri::WebviewUrl::default();
    #[cfg(not(debug_assertions))]
    let webview_url = tauri::WebviewUrl::App("index.html".into());

    let mut builder = tauri::WebviewWindowBuilder::new(app, EDITOR_LABEL, webview_url)
        .title("Skarn")
        .inner_size(1440.0, 900.0)
        .min_inner_size(960.0, 640.0)
        .center()
        .decorations(false)
        .visible(true)
        .skip_taskbar(false)
        .devtools(true)
        .on_navigation(crate::security::allow_shell_navigation)
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
    if let Some(icon) = resolve_app_icon(app) {
        builder = builder
            .icon(icon)
            .map_err(|cause| lifecycle_error("window_failed", cause.to_string()))?;
    }
    let window = builder
        .build()
        .map_err(|cause| lifecycle_error("window_failed", cause.to_string()))?;

    let _ = focus_webview_window(&window);
    Ok(window)
}

/// Create or focus the requested surface window and record it as `last_active_surface`.
pub fn open_surface_window<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    surface: AppSurface,
) -> Result<(), ProtocolErrorDto> {
    match surface {
        AppSurface::Editor => {
            ensure_editor_window(app)?;
        }
        AppSurface::Agents => {
            crate::agents_window::ensure_agents_window(app)?;
        }
    }
    if let Some(desktop) = app.try_state::<DesktopState>() {
        desktop.record_surface_focus(app, surface);
    }
    Ok(())
}

/// Perform an explicit application quit (from tray menu or OS shutdown), checking dirty buffers first.
#[cfg_attr(test, allow(dead_code))]
pub fn quit_application<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(desktop) = app.try_state::<DesktopState>() {
        match desktop.handle_close_request(crate::prompt_close_choice) {
            CloseOutcome::Close { .. } => {
                let _ = desktop.persist_layout();
                desktop.shutdown_terminals();
            }
            CloseOutcome::Stay => return,
            CloseOutcome::SaveFailed { saved, message } => {
                let _ = rfd::MessageDialog::new()
                    .set_title("Could not save")
                    .set_description(format!(
                        "{message}\n\n{saved} buffer(s) were already saved. Skarn will remain open."
                    ))
                    .set_buttons(rfd::MessageButtons::Ok)
                    .show();
                return;
            }
        }
    }
    crate::agents_window::persist_geometry_if_open(app);
    if let Some(lifecycle) = app.try_state::<WindowLifecycleState>() {
        lifecycle.set_explicit_quit(true);
    }
    let _ = app.remove_tray_by_id(TRAY_ID);
    app.exit(0);
}

/// Create or remove the system tray icon to match `keep_running_in_tray`.
pub fn sync_tray_icon<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    enabled: bool,
) -> Result<(), ProtocolErrorDto> {
    if !enabled {
        let _ = app.remove_tray_by_id(TRAY_ID);
        return Ok(());
    }
    if app.tray_by_id(TRAY_ID).is_some() {
        return Ok(());
    }
    #[cfg(test)]
    {
        let _ = app;
        Ok(())
    }
    #[cfg(not(test))]
    {
        use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
        use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

        let open_agents = MenuItemBuilder::with_id(TRAY_MENU_OPEN_AGENTS, "Open Agents Window")
            .build(app)
            .map_err(|cause| lifecycle_error("tray_failed", cause.to_string()))?;
        let open_editor = MenuItemBuilder::with_id(TRAY_MENU_OPEN_EDITOR, "Open Code Editor")
            .build(app)
            .map_err(|cause| lifecycle_error("tray_failed", cause.to_string()))?;
        let separator = PredefinedMenuItem::separator(app)
            .map_err(|cause| lifecycle_error("tray_failed", cause.to_string()))?;
        let quit = MenuItemBuilder::with_id(TRAY_MENU_QUIT, "Quit Skarn")
            .build(app)
            .map_err(|cause| lifecycle_error("tray_failed", cause.to_string()))?;
        let menu = MenuBuilder::new(app)
            .items(&[&open_agents, &open_editor, &separator, &quit])
            .build()
            .map_err(|cause| lifecycle_error("tray_failed", cause.to_string()))?;

        let mut builder = TrayIconBuilder::with_id(TRAY_ID)
            .tooltip("Skarn")
            .menu(&menu)
            .show_menu_on_left_click(false)
            .on_menu_event(|app, event| match event.id().as_ref() {
                TRAY_MENU_OPEN_AGENTS => {
                    let _ = open_surface_window(app, AppSurface::Agents);
                }
                TRAY_MENU_OPEN_EDITOR => {
                    let _ = open_surface_window(app, AppSurface::Editor);
                }
                TRAY_MENU_QUIT => {
                    quit_application(app);
                }
                _ => {}
            })
            .on_tray_icon_event(|tray, event| {
                let is_primary_activate = matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    }
                );
                if !is_primary_activate {
                    return;
                }
                let app = tray.app_handle();
                let target = app
                    .try_state::<DesktopState>()
                    .map(|desktop| AppSurface::from_persisted(&desktop.last_active_surface()))
                    .unwrap_or(AppSurface::Editor);
                let _ = open_surface_window(app, target);
            });

        if let Some(icon) = resolve_app_icon(app) {
            builder = builder.icon(icon);
        }

        builder
            .build(app)
            .map_err(|cause| lifecycle_error("tray_failed", cause.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_editor_while_agents_is_open_keeps_app_alive() {
        assert!(!should_exit_on_window_close(
            AppSurface::Editor,
            true,
            true,
            false
        ));
        assert!(!should_exit_on_window_close(
            AppSurface::Editor,
            true,
            true,
            true
        ));
        assert!(!should_exit_on_window_close(
            AppSurface::Agents,
            true,
            true,
            false
        ));
        assert!(!should_exit_on_window_close(
            AppSurface::Agents,
            true,
            true,
            true
        ));
    }

    #[test]
    fn closing_last_window_respects_keep_running_in_tray() {
        assert!(should_exit_on_window_close(
            AppSurface::Editor,
            true,
            false,
            false
        ));
        assert!(should_exit_on_window_close(
            AppSurface::Agents,
            false,
            true,
            false
        ));
        assert!(!should_exit_on_window_close(
            AppSurface::Editor,
            true,
            false,
            true
        ));
        assert!(!should_exit_on_window_close(
            AppSurface::Agents,
            false,
            true,
            true
        ));
    }

    #[test]
    fn launch_surface_resolution_covers_all_modes_and_cli_overrides() {
        assert_eq!(
            resolve_launch_surface(StartupMode::AgentsStandalone, "editor", None),
            AppSurface::Agents
        );
        assert_eq!(
            resolve_launch_surface(StartupMode::EditorSplit, "agents", None),
            AppSurface::Editor
        );
        assert_eq!(
            resolve_launch_surface(StartupMode::RestoreLast, "agents", None),
            AppSurface::Agents
        );
        assert_eq!(
            resolve_launch_surface(StartupMode::RestoreLast, "editor", None),
            AppSurface::Editor
        );
        // Invalid or legacy surface falls back safely to Editor.
        assert_eq!(
            resolve_launch_surface(StartupMode::RestoreLast, "unknown", None),
            AppSurface::Editor
        );

        // CLI overrides take precedence over persisted startup_mode.
        assert_eq!(
            resolve_launch_surface(
                StartupMode::EditorSplit,
                "editor",
                parse_cli_surface_override(["--agents"])
            ),
            AppSurface::Agents
        );
        assert_eq!(
            resolve_launch_surface(
                StartupMode::AgentsStandalone,
                "agents",
                parse_cli_surface_override(["--editor"])
            ),
            AppSurface::Editor
        );
        assert_eq!(
            parse_cli_surface_override(["--agents", "--editor"]),
            Some(AppSurface::Editor)
        );
        assert_eq!(parse_cli_surface_override(["--", "--agents"]), None);
    }

    #[test]
    fn single_instance_resolution_targets_open_or_configured_surface() {
        assert_eq!(
            resolve_single_instance_surface(None, false, true, StartupMode::EditorSplit, "editor"),
            AppSurface::Agents
        );
        assert_eq!(
            resolve_single_instance_surface(
                None,
                true,
                false,
                StartupMode::AgentsStandalone,
                "agents"
            ),
            AppSurface::Editor
        );
        assert_eq!(
            resolve_single_instance_surface(None, true, true, StartupMode::EditorSplit, "agents"),
            AppSurface::Agents
        );
        assert_eq!(
            resolve_single_instance_surface(
                None,
                false,
                false,
                StartupMode::AgentsStandalone,
                "editor"
            ),
            AppSurface::Agents
        );
        assert_eq!(
            resolve_single_instance_surface(
                Some(AppSurface::Editor),
                false,
                true,
                StartupMode::AgentsStandalone,
                "agents"
            ),
            AppSurface::Editor
        );
    }

    #[test]
    fn bundled_png_icons_decode_cleanly_for_windows_and_tray() {
        let icon_32 = tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))
            .expect("32x32.png decodes via image-png");
        assert_eq!((icon_32.width(), icon_32.height()), (32, 32));

        let icon_128 = tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png"))
            .expect("128x128.png decodes via image-png");
        assert_eq!((icon_128.width(), icon_128.height()), (128, 128));

        let icon_main = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))
            .expect("icon.png decodes via image-png");
        assert_eq!((icon_main.width(), icon_main.height()), (256, 256));

        let app = tauri::test::mock_app();
        assert!(resolve_app_icon(app.handle()).is_some());
    }
}
