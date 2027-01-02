use std::sync::Arc;

use gpui::{
    px, size, AnyWindowHandle, App, AppContext, Bounds, Entity, Global, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions,
};
use skarn_runtime::{AppSurface, SkarnRuntime};

use super::agents_window::AgentsWindow;
use crate::editor_window::EditorWindow;
use crate::image_preview_window::ImagePreviewWindow;
use crate::runtime_bridge::RuntimeBridge;

/// Hoisted process-wide services owned by GPUI `Global` state (strict peer architecture).
/// Neither `AgentsWindow` nor `EditorWindow` owns the other or calls `cx.quit()`.
#[derive(Clone)]
pub struct AppServices {
    #[allow(dead_code)]
    pub runtime: Arc<SkarnRuntime>,
    pub bridge: Entity<RuntimeBridge>,
}

impl Global for AppServices {}

/// Single-process window registry tracking live typed peer handles.
/// Closing either window clears ONLY its own handle; the application exits only
/// when the last open window closes.
#[derive(Default)]
pub struct WindowRegistry {
    pub agents: Option<WindowHandle<AgentsWindow>>,
    pub editor: Option<WindowHandle<EditorWindow>>,
    pub preview_windows: Vec<WindowHandle<ImagePreviewWindow>>,
}

impl Global for WindowRegistry {}

pub fn init_app_globals(runtime: Arc<SkarnRuntime>, run_boot_probe: bool, cx: &mut App) {
    let rt_for_bridge = Arc::clone(&runtime);
    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(rt_for_bridge, run_boot_probe, cx));
    cx.set_global(AppServices { runtime, bridge });
    cx.set_global(WindowRegistry::default());
}

pub(crate) fn ensure_registry(cx: &mut App) {
    if cx.try_global::<WindowRegistry>().is_none() {
        cx.set_global(WindowRegistry::default());
    }
}

pub fn clear_agents_window_handle(cx: &mut App) {
    if cx.try_global::<WindowRegistry>().is_some() {
        cx.global_mut::<WindowRegistry>().agents = None;
    }
}

pub fn clear_editor_window_handle(cx: &mut App) {
    if cx.try_global::<WindowRegistry>().is_some() {
        cx.global_mut::<WindowRegistry>().editor = None;
    }
}

pub fn remove_preview_window_handle(handle: AnyWindowHandle, cx: &mut App) {
    if cx.try_global::<WindowRegistry>().is_some() {
        cx.global_mut::<WindowRegistry>()
            .preview_windows
            .retain(|existing| AnyWindowHandle::from(*existing) != handle);
    }
}

fn agents_window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1240.0), px(820.0)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Skarn — Agents".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        window_min_size: Some(size(px(820.0), px(560.0))),
        app_id: Some("app.skarn.gpui".into()),
        ..Default::default()
    }
}

fn editor_window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1400.0), px(880.0)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Skarn — Editor".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        window_min_size: Some(size(px(960.0), px(600.0))),
        app_id: Some("app.skarn.gpui.editor".into()),
        ..Default::default()
    }
}

/// Explicitly assign `WM_SETICON` (`ICON_BIG` and `ICON_SMALL`) from the
/// embedded PE icon resource `1` so the Windows 11 taskbar, Alt+Tab switcher,
/// and window frame always receive exact native-sized icons.
#[cfg(all(windows, not(test)))]
pub(crate) fn apply_window_icon(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED,
        SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
    };

    if let Ok(handle) = HasWindowHandle::window_handle(window) {
        if let RawWindowHandle::Win32(win32) = handle.as_raw() {
            let hwnd = win32.hwnd.get() as HWND;
            unsafe {
                let hinst = GetModuleHandleW(std::ptr::null());
                let res_id = std::ptr::without_provenance::<u16>(1);
                let big = LoadImageW(
                    hinst,
                    res_id,
                    IMAGE_ICON,
                    GetSystemMetrics(SM_CXICON),
                    GetSystemMetrics(SM_CYICON),
                    LR_SHARED,
                );
                if !big.is_null() {
                    SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, big as isize);
                }
                let small = LoadImageW(
                    hinst,
                    res_id,
                    IMAGE_ICON,
                    GetSystemMetrics(SM_CXSMICON),
                    GetSystemMetrics(SM_CYSMICON),
                    LR_SHARED,
                );
                if !small.is_null() {
                    SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small as isize);
                }
            }
        }
    }
}

#[cfg(any(not(windows), test))]
pub(crate) fn apply_window_icon(_window: &Window) {}

/// Open (or focus if already open) the peer `AgentsWindow` inside the same OS process.
pub fn open_or_focus_agents_window(bridge: Entity<RuntimeBridge>, cx: &mut App) {
    open_agents_window_internal(bridge, false, cx);
}

pub fn open_agents_window_for_startup(bridge: Entity<RuntimeBridge>, cx: &mut App) {
    open_agents_window_internal(bridge, true, cx);
}

fn open_agents_window_internal(bridge: Entity<RuntimeBridge>, show_intro: bool, cx: &mut App) {
    ensure_registry(cx);
    if let Some(handle) = cx.global::<WindowRegistry>().agents {
        let focused = handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                bridge.read(cx).record_surface_focus(AppSurface::Agents);
            })
            .is_ok();
        if focused {
            return;
        }
        cx.global_mut::<WindowRegistry>().agents = None;
    }
    let options = agents_window_options(cx);
    let task = cx.open_window(options, move |window, cx| {
        apply_window_icon(window);
        let root =
            cx.new(|cx| AgentsWindow::new_with_startup_intro(bridge.clone(), show_intro, cx));
        cx.observe_release(&root, |_, cx| clear_agents_window_handle(cx))
            .detach();
        let composer = root.read(cx).composer.clone();
        composer.update(cx, |c, cx| c.focus(window, cx));
        root
    });
    cx.spawn(async move |cx| {
        if let Ok(handle) = task.await {
            cx.update(|cx| {
                ensure_registry(cx);
                cx.global_mut::<WindowRegistry>().agents = Some(handle);
            });
        }
    })
    .detach();
}

/// Open (or focus if already open) the peer `EditorWindow` inside the same OS process.
pub fn open_or_focus_editor_window(bridge: Entity<RuntimeBridge>, cx: &mut App) {
    open_editor_window_internal(bridge, false, cx);
}

pub fn open_editor_window_for_startup(bridge: Entity<RuntimeBridge>, cx: &mut App) {
    open_editor_window_internal(bridge, true, cx);
}

fn open_editor_window_internal(bridge: Entity<RuntimeBridge>, show_intro: bool, cx: &mut App) {
    ensure_registry(cx);
    if let Some(handle) = cx.global::<WindowRegistry>().editor {
        let focused = handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                bridge.read(cx).record_surface_focus(AppSurface::Editor);
            })
            .is_ok();
        if focused {
            return;
        }
        cx.global_mut::<WindowRegistry>().editor = None;
    }
    let options = editor_window_options(cx);
    let task = cx.open_window(options, move |window, cx| {
        apply_window_icon(window);
        let root =
            cx.new(|cx| EditorWindow::new_with_startup_intro(bridge.clone(), show_intro, cx));
        cx.observe_release(&root, |_, cx| clear_editor_window_handle(cx))
            .detach();
        root
    });
    cx.spawn(async move |cx| {
        if let Ok(handle) = task.await {
            cx.update(|cx| {
                ensure_registry(cx);
                cx.global_mut::<WindowRegistry>().editor = Some(handle);
            });
        }
    })
    .detach();
}
