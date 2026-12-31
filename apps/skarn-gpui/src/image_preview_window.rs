//! Native frameless pop-out screenshot preview window (`ImagePreviewWindow`).
//!
//! Features:
//! - Calm `36px` Studio v3 titlebar (filename, `width × height` in `CommitMono` `tnum`,
//!   `Fit` / `100%` zoom buttons, `Copy Image`, `Pin on Top` toggle, and Close)
//! - Mouse-wheel zoom, click-drag pan when zoomed, and `Esc` to close
//! - Tracked in `WindowRegistry::preview_windows` independently of `AgentsWindow` / `EditorWindow`
//!   so opening or closing preview windows never affects peer window shutdown semantics.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    actions, div, img, point, prelude::*, px, size, App, Bounds, ClipboardItem, Context,
    CursorStyle, Entity, FocusHandle, Focusable, FontWeight, Image as GpuiImage, ImageSource,
    KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Point,
    Render, RenderImage, ScrollDelta, ScrollEvent, Task, Window, WindowBounds, WindowControlArea,
    WindowOptions,
};

use crate::image_attachments::{format_byte_size, gpui_format_for_mime};
use crate::runtime_bridge::RuntimeBridge;
use crate::theme::{
    tabular_nums, StudioTheme, CONTROL_H_MD, FONT_MONO, FONT_UI, RADIUS_SM, SPACE_1, SPACE_2,
    SPACE_3, TITLEBAR_HEIGHT_PX, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{icon, StudioIcon, ICON_MD, ICON_SM};

actions!(image_preview, [ClosePreview]);

pub fn register_keybindings(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        ClosePreview,
        Some("ImagePreview"),
    )]);
}

/// Shared image payload passed into both the in-app lightbox overlay and
/// standalone frameless `ImagePreviewWindow` instances.
#[derive(Clone)]
pub struct PreviewImageData {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub byte_size: usize,
    pub encoded_bytes: Vec<u8>,
    pub render_image: Arc<GpuiImage>,
    /// Pre-decoded, downscaled BGRA `RenderImage` for disk-backed previews so GPUI
    /// never caches a full-resolution bitmap in its global asset cache.
    pub decoded_image: Option<Arc<RenderImage>>,
    /// Backing file path used to load bytes lazily on Copy Image without keeping raw bytes in RAM.
    pub source_path: Option<std::path::PathBuf>,
}

impl PreviewImageData {
    pub fn image_source(&self) -> ImageSource {
        match &self.decoded_image {
            Some(decoded) => ImageSource::Render(Arc::clone(decoded)),
            None => ImageSource::Image(Arc::clone(&self.render_image)),
        }
    }

    pub fn dimensions_label(&self) -> String {
        format!("{} × {}", self.width, self.height)
    }

    pub fn metadata_label(&self) -> String {
        format!(
            "{} × {} · {}",
            self.width,
            self.height,
            format_byte_size(self.byte_size)
        )
    }

    pub fn to_clipboard_image(&self) -> GpuiImage {
        GpuiImage {
            format: gpui_format_for_mime(&self.mime_type),
            bytes: self.encoded_bytes.clone(),
            id: self.id.bytes().fold(0u64, |acc, b| {
                acc.wrapping_mul(1099511628211).wrapping_add(u64::from(b))
            }),
        }
    }

    pub fn to_clipboard_image_with_bytes(&self, bytes: Vec<u8>) -> GpuiImage {
        GpuiImage {
            format: gpui_format_for_mime(&self.mime_type),
            bytes,
            id: self.id.bytes().fold(0u64, |acc, b| {
                acc.wrapping_mul(1099511628211).wrapping_add(u64::from(b))
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ZoomMode {
    Fit,
    Scale(f32),
}

pub struct ImagePreviewWindow {
    bridge: Entity<RuntimeBridge>,
    data: PreviewImageData,
    focus_handle: FocusHandle,
    zoom: ZoomMode,
    pan: Point<f32>,
    is_dragging: bool,
    drag_start_mouse: Point<f32>,
    drag_start_pan: Point<f32>,
    pinned_on_top: bool,
    copied: bool,
    _copy_reset_task: Task<()>,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl ImagePreviewWindow {
    pub fn new(
        data: PreviewImageData,
        bridge: Entity<RuntimeBridge>,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_theme_variant = bridge.read(cx).theme_variant;
        cx.observe(&bridge, |this, b, cx| {
            let variant = b.read(cx).theme_variant;
            if variant == this.last_theme_variant {
                return;
            }
            this.last_theme_variant = variant;
            cx.notify();
        })
        .detach();
        Self {
            bridge,
            data,
            focus_handle: cx.focus_handle(),
            zoom: ZoomMode::Fit,
            pan: point(0.0, 0.0),
            is_dragging: false,
            drag_start_mouse: point(0.0, 0.0),
            drag_start_pan: point(0.0, 0.0),
            pinned_on_top: false,
            copied: false,
            _copy_reset_task: Task::ready(()),
            last_theme_variant: initial_theme_variant,
        }
    }

    fn theme(&self, cx: &App) -> StudioTheme {
        self.bridge.read(cx).theme()
    }

    fn zoom_label(&self) -> String {
        match self.zoom {
            ZoomMode::Fit => "Fit".to_string(),
            ZoomMode::Scale(s) => format!("{}%", (s * 100.0).round() as u32),
        }
    }

    fn set_fit(&mut self, cx: &mut Context<Self>) {
        self.zoom = ZoomMode::Fit;
        self.pan = point(0.0, 0.0);
        cx.notify();
    }

    fn set_actual_size(&mut self, cx: &mut Context<Self>) {
        self.zoom = ZoomMode::Scale(1.0);
        self.pan = point(0.0, 0.0);
        cx.notify();
    }

    fn copy_image(&mut self, cx: &mut Context<Self>) {
        let clip_img = if !self.data.encoded_bytes.is_empty() {
            Some(self.data.to_clipboard_image())
        } else if let Some(path) = &self.data.source_path {
            std::fs::read(path)
                .ok()
                .filter(|b| {
                    !b.is_empty() && b.len() as u64 <= crate::image_attachments::MAX_DISK_READ_BYTES
                })
                .map(|bytes| self.data.to_clipboard_image_with_bytes(bytes))
        } else {
            None
        };
        let Some(clip_img) = clip_img else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_image(&clip_img));
        self.copied = true;
        cx.notify();
        self._copy_reset_task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |view, cx| {
                view.copied = false;
                cx.notify();
            });
        });
    }

    fn toggle_pin_on_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(windows) {
            return;
        }
        self.pinned_on_top = !self.pinned_on_top;
        apply_topmost(window, self.pinned_on_top);
        cx.notify();
    }

    fn on_close(&mut self, _: &ClosePreview, window: &mut Window, _cx: &mut Context<Self>) {
        window.remove_window();
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let delta_y = match event.delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => f32::from(p.y) / 40.0,
        };
        if delta_y.abs() < f32::EPSILON {
            return;
        }
        let current = match self.zoom {
            ZoomMode::Fit => 1.0,
            ZoomMode::Scale(s) => s,
        };
        let factor = if delta_y > 0.0 { 1.15 } else { 1.0 / 1.15 };
        let next = (current * factor).clamp(0.25, 8.0);
        self.zoom = ZoomMode::Scale(next);
        cx.notify();
    }

    fn on_canvas_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        if matches!(self.zoom, ZoomMode::Scale(_)) {
            self.is_dragging = true;
            self.drag_start_mouse = point(f32::from(event.position.x), f32::from(event.position.y));
            self.drag_start_pan = self.pan;
            cx.notify();
        }
    }

    fn on_canvas_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_dragging {
            let dx = f32::from(event.position.x) - self.drag_start_mouse.x;
            let dy = f32::from(event.position.y) - self.drag_start_mouse.y;
            self.pan = point(self.drag_start_pan.x + dx, self.drag_start_pan.y + dy);
            cx.notify();
        }
    }

    fn on_canvas_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_dragging {
            self.is_dragging = false;
            cx.notify();
        }
    }

    fn titlebar_button(
        &self,
        id: &'static str,
        label: Option<&'static str>,
        ic: Option<StudioIcon>,
        active: bool,
        t: StudioTheme,
    ) -> gpui::Stateful<gpui::Div> {
        let fg = if active { t.pyrite } else { t.ink_secondary };
        div()
            .id(id)
            .h(px(CONTROL_H_MD))
            .px(px(if label.is_some() { SPACE_2 } else { 4.0 }))
            .rounded(px(RADIUS_SM))
            .border_1()
            .border_color(if active { t.pyrite } else { t.grid_minor })
            .bg(if active { t.surface_3 } else { t.surface })
            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .text_size(px(TYPE_META))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .when_some(ic, |el, icon_kind| el.child(icon(icon_kind, ICON_SM, fg)))
            .when_some(label, |el, text| el.child(text))
    }
}

impl Focusable for ImagePreviewWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ImagePreviewWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let is_fit = matches!(self.zoom, ZoomMode::Fit);
        let is_100 = matches!(self.zoom, ZoomMode::Scale(s) if (s - 1.0).abs() < 0.01);
        let scaled_size = match self.zoom {
            ZoomMode::Fit => None,
            ZoomMode::Scale(s) => Some((
                (self.data.width as f32 * s).max(16.0),
                (self.data.height as f32 * s).max(16.0),
            )),
        };

        div()
            .id("skarn-image-preview-root")
            .key_context("ImagePreview")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_close))
            .size_full()
            .bg(t.ground)
            .border_1()
            .border_color(t.grid_major)
            .text_color(t.ink_primary)
            .font_family(FONT_UI)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Calm 40px frameless titlebar (parity with Agents & Editor windows)
            .child(
                div()
                    .id("preview-titlebar")
                    .h(px(TITLEBAR_HEIGHT_PX))
                    .w_full()
                    .flex_shrink_0()
                    .px(px(SPACE_2))
                    .bg(t.surface)
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_3))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .window_control_area(WindowControlArea::Drag)
                            .child(icon(StudioIcon::Image, ICON_MD, t.ink_muted))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(TYPE_UI))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_bright)
                                    .child(self.data.filename.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_muted)
                                    .child(self.data.dimensions_label()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_secondary)
                                    .child(self.zoom_label()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(SPACE_1))
                            .flex_shrink_0()
                            .child(
                                self.titlebar_button(
                                    "preview-fit-btn",
                                    Some("Fit"),
                                    None,
                                    is_fit,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.set_fit(cx))),
                            )
                            .child(
                                self.titlebar_button(
                                    "preview-100-btn",
                                    Some("100%"),
                                    None,
                                    is_100,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.set_actual_size(cx))),
                            )
                            .child(
                                self.titlebar_button(
                                    "preview-copy-btn",
                                    Some(if self.copied { "Copied" } else { "Copy Image" }),
                                    Some(if self.copied {
                                        StudioIcon::Check
                                    } else {
                                        StudioIcon::Copy
                                    }),
                                    self.copied,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.copy_image(cx))),
                            )
                            .when(cfg!(windows), |row| {
                                row.child(
                                    self.titlebar_button(
                                        "preview-pin-btn",
                                        Some(if self.pinned_on_top { "Pinned" } else { "Pin" }),
                                        Some(StudioIcon::Pin),
                                        self.pinned_on_top,
                                        t,
                                    )
                                    .tooltip(crate::ui::studio_tooltip(
                                        t,
                                        if self.pinned_on_top {
                                            "Unpin from top"
                                        } else {
                                            "Pin window on top"
                                        },
                                    ))
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.toggle_pin_on_top(window, cx);
                                        },
                                    )),
                                )
                            })
                            .child(
                                self.titlebar_button(
                                    "preview-close-btn",
                                    None,
                                    Some(StudioIcon::Close),
                                    false,
                                    t,
                                )
                                .tooltip(crate::ui::studio_tooltip(t, "Close preview (Esc)"))
                                .on_click(cx.listener(
                                    |_, _, window, _| {
                                        window.remove_window();
                                    },
                                )),
                            ),
                    ),
            )
            // Zoomable / pannable matte image stage
            .child(
                div()
                    .id("preview-stage")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(t.well)
                    .overflow_hidden()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor(if matches!(self.zoom, ZoomMode::Scale(_)) {
                        if self.is_dragging {
                            CursorStyle::ClosedHand
                        } else {
                            CursorStyle::OpenHand
                        }
                    } else {
                        CursorStyle::Arrow
                    })
                    .on_scroll(cx.listener(Self::on_scroll))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_canvas_mouse_down))
                    .on_mouse_move(cx.listener(Self::on_canvas_mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_canvas_mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_canvas_mouse_up))
                    .child(if let Some((w, h)) = scaled_size {
                        div()
                            .relative()
                            .left(px(self.pan.x))
                            .top(px(self.pan.y))
                            .child(
                                img(self.data.image_source())
                                    .w(px(w))
                                    .h(px(h))
                                    .object_fit(ObjectFit::Contain),
                            )
                            .into_any_element()
                    } else {
                        img(self.data.image_source())
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    }),
            )
    }
}

/// Apply Win32 topmost Z-order (`HWND_TOPMOST` / `HWND_NOTOPMOST`) on Windows.
/// Safely no-op in headless tests and non-Windows platforms.
#[cfg(all(windows, not(test)))]
fn apply_topmost(window: &Window, topmost: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };

    if let Ok(handle) = HasWindowHandle::window_handle(window) {
        if let RawWindowHandle::Win32(win32) = handle.as_raw() {
            let hwnd = win32.hwnd.get() as HWND;
            let insert_after = if topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            unsafe {
                SetWindowPos(
                    hwnd,
                    insert_after,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

#[cfg(any(not(windows), test))]
fn apply_topmost(_window: &Window, _topmost: bool) {}

/// Compute calm initial frameless window size scaled cleanly to image aspect ratio.
pub fn preview_window_options(data: &PreviewImageData, cx: &App) -> WindowOptions {
    let img_w = (data.width.max(1)) as f32;
    let img_h = (data.height.max(1)) as f32;
    let titlebar_h = TITLEBAR_HEIGHT_PX;
    let max_w = 1080.0;
    let max_h = 740.0;
    let scale = (max_w / img_w).min(max_h / img_h).min(1.0);
    let win_w = (img_w * scale + 24.0).clamp(480.0, 1120.0);
    let win_h = (img_h * scale + titlebar_h + 24.0).clamp(360.0, 780.0);
    let bounds = Bounds::centered(None, size(px(win_w), px(win_h)), cx);

    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        window_min_size: Some(size(px(360.0), px(260.0))),
        app_id: Some("app.skarn.gpui.preview".into()),
        ..Default::default()
    }
}

/// Open a new frameless `ImagePreviewWindow` tracked independently inside `WindowRegistry::preview_windows`.
pub fn open_image_preview_window(
    data: PreviewImageData,
    bridge: Entity<RuntimeBridge>,
    cx: &mut App,
) {
    crate::ensure_registry(cx);
    let options = preview_window_options(&data, cx);
    let task = cx.open_window(options, move |window, cx| {
        crate::apply_window_icon(window);
        let decoded_on_close = data.decoded_image.clone();
        let root = cx.new(|cx| ImagePreviewWindow::new(data, bridge.clone(), cx));
        let win_handle = window.window_handle();
        cx.observe_release(&root, move |_, cx| {
            if let Some(ri) = &decoded_on_close {
                cx.drop_image(Arc::clone(ri), None);
            }
            crate::remove_preview_window_handle(win_handle, cx);
        })
        .detach();
        let fh = root.read(cx).focus_handle.clone();
        window.focus(&fh, cx);
        root
    });
    cx.spawn(async move |cx| {
        if let Ok(handle) = task.await {
            cx.update(|cx| {
                crate::ensure_registry(cx);
                cx.global_mut::<crate::WindowRegistry>()
                    .preview_windows
                    .push(handle);
            });
        }
    })
    .detach();
}

/// Helper used by tests to inspect live preview window count without touching peer windows.
#[cfg(test)]
pub fn register_preview_handle(handle: gpui::WindowHandle<ImagePreviewWindow>, cx: &mut App) {
    crate::ensure_registry(cx);
    cx.global_mut::<crate::WindowRegistry>()
        .preview_windows
        .push(handle);
}
