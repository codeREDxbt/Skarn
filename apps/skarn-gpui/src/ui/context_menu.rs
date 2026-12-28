//! Reusable, viewport-clamped Studio v3 Right-Click Context Menu primitive.
//!
//! Renders on a top overlay layer via `deferred(anchored().position(...))` with:
//! - Studio v3 matte floating surface (`surface_floating`), 1px hairline (`grid_major`)
//! - Exact cursor coordinate clamping inside `window.viewport_size()`
//! - Keyboard navigation (`Up` / `Down` / `Enter` / `Esc`)
//! - Click-outside dismissal (`on_mouse_down_out`)
//! - Separators, section headers, disabled states, danger tone, monochrome SVG icons
//! - Right-aligned `CommitMono` shortcut hints

use std::rc::Rc;

use gpui::{
    actions, anchored, deferred, div, point, prelude::*, px, size, App, Context, FocusHandle,
    Focusable, KeyBinding, MouseButton, Pixels, Point, Render, ScrollHandle, SharedString, Size,
    Window,
};

use crate::theme::{
    concentric_radius, StudioTheme, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF, TYPE_UI,
};
use crate::ui::icons::{icon, StudioIcon, ICON_SM};
use crate::ui::primitives::{StudioEyebrow, StudioKeycap};

pub const CONTEXT_MENU_WIDTH_PX: f32 = 228.0;
pub const CONTEXT_MENU_MARGIN_PX: f32 = 8.0;
pub const CONTEXT_MENU_PADDING_PX: f32 = 4.0;
pub const CONTEXT_MENU_ROW_HEIGHT_PX: f32 = 28.0;
pub const CONTEXT_MENU_SEP_HEIGHT_PX: f32 = 9.0;
pub const CONTEXT_MENU_HEADER_HEIGHT_PX: f32 = 22.0;

actions!(
    studio_context_menu,
    [MenuUp, MenuDown, MenuConfirm, MenuDismiss]
);

/// Spawn the platform opener with detached stdio and zero shell interpolation.
fn spawn_detached_open(target: &std::ffi::OsStr) {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = skarn_core::hidden_std_command("explorer.exe");
        c.arg(target);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(target);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(target);
        c
    };
    #[cfg(any(target_os = "windows", unix))]
    {
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let _ = cmd.spawn();
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    let _ = target;
}

/// Reveal a workspace file or directory in the OS file explorer without shell interpolation.
pub fn reveal_in_file_explorer(abs_path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = skarn_core::hidden_std_command("explorer.exe");
        if abs_path.is_dir() {
            cmd.arg(abs_path);
        } else {
            cmd.arg(format!("/select,{}", abs_path.display()));
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let _ = cmd.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(abs_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if abs_path.is_dir() {
            abs_path
        } else {
            abs_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(abs_path)
        };
        spawn_detached_open(target.as_os_str());
    }
}

/// Open a file with the OS default application without shell interpolation.
pub fn open_file_externally(abs_path: &std::path::Path) {
    if !abs_path.exists() {
        return;
    }
    spawn_detached_open(abs_path.as_os_str());
}

/// Validate that an external URL uses strictly the `http` or `https` scheme with a non-empty host.
pub fn is_safe_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let host = rest.split(&['/', '?', '#'][..]).next().unwrap_or("").trim();
    !host.is_empty() && !trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Open an http/https URL in the user's default browser without shell interpolation.
pub fn open_url_externally(url: &str) {
    let trimmed = url.trim();
    if !is_safe_http_url(trimmed) {
        return;
    }
    spawn_detached_open(std::ffi::OsStr::new(trimmed));
}

/// Register keyboard navigation bindings for `StudioContextMenu`.
pub fn register_context_menu_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", MenuUp, Some("StudioContextMenu")),
        KeyBinding::new("down", MenuDown, Some("StudioContextMenu")),
        KeyBinding::new("enter", MenuConfirm, Some("StudioContextMenu")),
        KeyBinding::new("escape", MenuDismiss, Some("StudioContextMenu")),
    ]);
}

pub type ContextMenuCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;

/// One selectable action row inside a `StudioContextMenu`.
#[derive(Clone)]
pub struct ContextMenuItem {
    pub id: SharedString,
    pub label: SharedString,
    pub icon: Option<StudioIcon>,
    pub shortcut: Option<SharedString>,
    pub disabled: bool,
    pub danger: bool,
    pub on_select: ContextMenuCallback,
}

impl ContextMenuItem {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        on_select: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            shortcut: None,
            disabled: false,
            danger: false,
            on_select: Rc::new(on_select),
        }
    }

    pub fn with_icon(mut self, ic: StudioIcon) -> Self {
        self.icon = Some(ic);
        self
    }

    pub fn with_shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }
}

/// Entry inside a `StudioContextMenu`.
#[derive(Clone)]
pub enum ContextMenuEntry {
    Action(ContextMenuItem),
    Separator,
    #[allow(dead_code)]
    Header(SharedString),
}

impl ContextMenuEntry {
    pub fn is_selectable(&self) -> bool {
        matches!(self, Self::Action(item) if !item.disabled)
    }
}

/// Deterministically estimate the menu bounding box `(width, height)` for viewport clamping.
pub fn estimate_menu_size(entries: &[ContextMenuEntry], viewport: Size<Pixels>) -> Size<Pixels> {
    let mut h = CONTEXT_MENU_PADDING_PX * 2.0;
    for entry in entries {
        h += match entry {
            ContextMenuEntry::Action(_) => CONTEXT_MENU_ROW_HEIGHT_PX,
            ContextMenuEntry::Separator => CONTEXT_MENU_SEP_HEIGHT_PX,
            ContextMenuEntry::Header(_) => CONTEXT_MENU_HEADER_HEIGHT_PX,
        };
    }
    let max_w = (f32::from(viewport.width) - CONTEXT_MENU_MARGIN_PX * 2.0).max(120.0);
    let max_h = (f32::from(viewport.height) - CONTEXT_MENU_MARGIN_PX * 2.0).max(40.0);
    size(px(CONTEXT_MENU_WIDTH_PX.min(max_w)), px(h.min(max_h)))
}

/// Clamp a context menu top-left origin so the entire menu stays strictly inside the viewport
/// with `CONTEXT_MENU_MARGIN_PX` clearance on all edges.
pub fn clamp_menu_origin(
    cursor: Point<Pixels>,
    menu_size: Size<Pixels>,
    viewport: Size<Pixels>,
) -> Point<Pixels> {
    let vw = f32::from(viewport.width);
    let vh = f32::from(viewport.height);
    let mw = f32::from(menu_size.width);
    let mh = f32::from(menu_size.height);
    let margin = CONTEXT_MENU_MARGIN_PX;

    let max_x = (vw - mw - margin).max(margin);
    let max_y = (vh - mh - margin).max(margin);

    let x = f32::from(cursor.x).clamp(margin, max_x);
    let y = f32::from(cursor.y).clamp(margin, max_y);

    point(px(x), px(y))
}

/// Find the next enabled action index moving by `delta` (`1` = down, `-1` = up), wrapping cleanly.
pub fn step_selected_index(
    entries: &[ContextMenuEntry],
    current: Option<usize>,
    delta: isize,
) -> Option<usize> {
    let selectable: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| e.is_selectable().then_some(i))
        .collect();
    if selectable.is_empty() {
        return None;
    }
    let Some(cur) = current else {
        return if delta >= 0 {
            selectable.first().copied()
        } else {
            selectable.last().copied()
        };
    };
    let pos = selectable.iter().position(|&i| i == cur).unwrap_or(0) as isize;
    let len = selectable.len() as isize;
    let next_pos = (pos + delta).rem_euclid(len) as usize;
    selectable.get(next_pos).copied()
}

/// Reusable floating right-click context menu entity.
///
/// Views store `context_menu: Option<Entity<StudioContextMenu>>` and render it
/// directly inside their root element; because it uses `deferred(anchored().position(...))`,
/// it paints above all panels regardless of parent `overflow_hidden` or scroll offsets.
pub struct StudioContextMenu {
    theme: StudioTheme,
    position: Point<Pixels>,
    entries: Vec<ContextMenuEntry>,
    selected_index: Option<usize>,
    scroll_handle: ScrollHandle,
    focus_handle: FocusHandle,
    return_focus: Option<FocusHandle>,
    on_dismiss: ContextMenuCallback,
    dismissed: bool,
    #[cfg(test)]
    pub last_clamped_origin: Option<Point<Pixels>>,
    #[cfg(test)]
    pub last_menu_size: Option<Size<Pixels>>,
}

impl StudioContextMenu {
    pub fn open(
        theme: StudioTheme,
        position: Point<Pixels>,
        entries: Vec<ContextMenuEntry>,
        return_focus: Option<FocusHandle>,
        on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let selected_index = step_selected_index(&entries, None, 1);
        window.focus(&focus_handle, cx);
        Self {
            theme,
            position,
            entries,
            selected_index,
            scroll_handle: ScrollHandle::new(),
            focus_handle,
            return_focus,
            on_dismiss: Rc::new(on_dismiss),
            dismissed: false,
            #[cfg(test)]
            last_clamped_origin: None,
            #[cfg(test)]
            last_menu_size: None,
        }
    }

    pub fn set_theme(&mut self, theme: StudioTheme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn is_dismissed(&self) -> bool {
        self.dismissed
    }

    #[cfg(test)]
    pub fn trigger_by_id(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(idx) = self.entries.iter().position(|e| matches!(e, ContextMenuEntry::Action(item) if item.id.as_ref() == id && !item.disabled)) else {
            return false;
        };
        self.activate_index(idx, window, cx);
        true
    }

    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dismissed {
            return;
        }
        self.dismissed = true;
        if let Some(prev) = self.return_focus.take() {
            window.focus(&prev, cx);
        }
        let cb = self.on_dismiss.clone();
        cb(window, cx);
    }

    pub fn activate_index(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ContextMenuEntry::Action(item)) = self.entries.get(idx) else {
            return;
        };
        if item.disabled {
            return;
        }
        let action_cb = item.on_select.clone();
        let dismiss_cb = self.on_dismiss.clone();
        let return_focus = self.return_focus.take();
        self.dismissed = true;
        if let Some(prev) = return_focus {
            window.focus(&prev, cx);
        }
        dismiss_cb(window, cx);
        action_cb(window, cx);
    }

    fn on_up(&mut self, _: &MenuUp, _window: &mut Window, cx: &mut Context<Self>) {
        self.selected_index = step_selected_index(&self.entries, self.selected_index, -1);
        if let Some(idx) = self.selected_index {
            self.scroll_handle.scroll_to_item(idx);
        }
        cx.notify();
    }

    fn on_down(&mut self, _: &MenuDown, _window: &mut Window, cx: &mut Context<Self>) {
        self.selected_index = step_selected_index(&self.entries, self.selected_index, 1);
        if let Some(idx) = self.selected_index {
            self.scroll_handle.scroll_to_item(idx);
        }
        cx.notify();
    }

    fn on_confirm(&mut self, _: &MenuConfirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(idx) = self.selected_index {
            self.activate_index(idx, window, cx);
        }
    }

    fn on_dismiss_action(&mut self, _: &MenuDismiss, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
    }
}

impl Focusable for StudioContextMenu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StudioContextMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dismissed {
            return div().into_any_element();
        }
        let t = self.theme;
        let viewport = window.viewport_size();
        let menu_size = estimate_menu_size(&self.entries, viewport);
        let origin = clamp_menu_origin(self.position, menu_size, viewport);
        #[cfg(test)]
        {
            self.last_clamped_origin = Some(origin);
            self.last_menu_size = Some(menu_size);
        }
        let max_h = (f32::from(viewport.height) - CONTEXT_MENU_MARGIN_PX * 2.0).max(40.0);
        let selected = self.selected_index;
        let entries = self.entries.clone();

        deferred(
            anchored()
                .position(origin)
                .snap_to_window_with_margin(px(CONTEXT_MENU_MARGIN_PX))
                .child(
                    div()
                        .id("studio-context-menu")
                        .key_context("StudioContextMenu")
                        .track_focus(&self.focus_handle)
                        .on_action(cx.listener(Self::on_up))
                        .on_action(cx.listener(Self::on_down))
                        .on_action(cx.listener(Self::on_confirm))
                        .on_action(cx.listener(Self::on_dismiss_action))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down(MouseButton::Right, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                            this.dismiss(window, cx);
                        }))
                        .occlude()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .w(menu_size.width)
                        .max_h(px(max_h))
                        .p(px(CONTEXT_MENU_PADDING_PX))
                        .rounded(px(RADIUS_MD))
                        .bg(t.surface_floating)
                        .border_1()
                        .border_color(t.grid_major)
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll_handle)
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_HALF))
                        .children(entries.into_iter().enumerate().map(|(idx, entry)| {
                            match entry {
                                ContextMenuEntry::Separator => div()
                                    .w_full()
                                    .h(px(CONTEXT_MENU_SEP_HEIGHT_PX))
                                    .px(px(SPACE_2))
                                    .flex()
                                    .items_center()
                                    .child(div().w_full().h(px(1.0)).bg(t.grid_minor))
                                    .into_any_element(),
                                ContextMenuEntry::Header(label) => div()
                                    .w_full()
                                    .min_w_0()
                                    .h(px(CONTEXT_MENU_HEADER_HEIGHT_PX))
                                    .px(px(SPACE_2))
                                    .flex()
                                    .items_center()
                                    .overflow_hidden()
                                    .child(
                                        StudioEyebrow::render(t, label.as_ref())
                                            .w_full()
                                            .min_w_0()
                                            .truncate(),
                                    )
                                    .into_any_element(),
                                ContextMenuEntry::Action(item) => {
                                    let is_selected = !item.disabled && selected == Some(idx);
                                    let fg = if item.disabled {
                                        t.ink_disabled
                                    } else if item.danger {
                                        t.err
                                    } else if is_selected {
                                        t.ink_bright
                                    } else {
                                        t.ink_primary
                                    };
                                    let ic_fg = if item.disabled {
                                        t.ink_disabled
                                    } else if item.danger {
                                        t.err
                                    } else if is_selected {
                                        t.ink_bright
                                    } else {
                                        t.ink_secondary
                                    };
                                    let row_bg = if is_selected {
                                        if item.danger {
                                            t.err_well
                                        } else {
                                            t.surface_hover
                                        }
                                    } else {
                                        t.surface_floating.alpha(0.0)
                                    };
                                    let id = item.id.clone();
                                    let disabled = item.disabled;
                                    let mut row = div()
                                        .id(id)
                                        .w_full()
                                        .h(px(CONTEXT_MENU_ROW_HEIGHT_PX))
                                        .px(px(SPACE_2))
                                        .rounded(px(concentric_radius(RADIUS_MD, SPACE_1)))
                                        .bg(row_bg)
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_3))
                                        .text_size(px(TYPE_UI))
                                        .text_color(fg);
                                    if !disabled {
                                        let danger = item.danger;
                                        row = row
                                            .cursor_pointer()
                                            .hover(move |s| {
                                                s.bg(if danger {
                                                    t.err_well
                                                } else {
                                                    t.surface_hover
                                                })
                                                .text_color(if danger {
                                                    t.err
                                                } else {
                                                    t.ink_bright
                                                })
                                            })
                                            .active(move |s| {
                                                s.bg(if danger {
                                                    t.tint_err
                                                } else {
                                                    t.surface_active
                                                })
                                            })
                                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                                if this.selected_index != Some(idx) {
                                                    this.selected_index = Some(idx);
                                                    cx.notify();
                                                }
                                            }))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.activate_index(idx, window, cx);
                                            }));
                                    }
                                    row.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_2))
                                            .min_w_0()
                                            .flex_1()
                                            .when_some(item.icon, |el, ic| {
                                                el.child(
                                                    div()
                                                        .w(px(14.0))
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(icon(ic, ICON_SM, ic_fg)),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .child(item.label),
                                            ),
                                    )
                                    .when_some(item.shortcut, |el, sc| {
                                        el.child(
                                            StudioKeycap::render(t, sc).when(item.disabled, |kc| {
                                                kc.text_color(t.ink_disabled)
                                            }),
                                        )
                                    })
                                    .into_any_element()
                                }
                            }
                        })),
                ),
        )
        .priority(90)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> Vec<ContextMenuEntry> {
        vec![
            ContextMenuEntry::Action(ContextMenuItem::new("a", "Copy", |_, _| {})),
            ContextMenuEntry::Action(ContextMenuItem::new("b", "Paste", |_, _| {}).disabled(true)),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Action(ContextMenuItem::new("c", "Select All", |_, _| {})),
        ]
    }

    #[test]
    fn is_safe_http_url_allows_only_http_and_https_with_host() {
        assert!(is_safe_http_url("https://example.com"));
        assert!(is_safe_http_url("http://localhost:3000/path?q=1"));
        assert!(is_safe_http_url("  HTTPS://skarn.dev  "));
        assert!(!is_safe_http_url(""));
        assert!(!is_safe_http_url("https://"));
        assert!(!is_safe_http_url("javascript:alert(1)"));
        assert!(!is_safe_http_url("file:///etc/passwd"));
        assert!(!is_safe_http_url("data:text/html,<h1>hi</h1>"));
        assert!(!is_safe_http_url("https://example.com/a b"));
    }

    #[test]
    fn clamps_origin_within_viewport_bounds() {
        let viewport = size(px(800.0), px(600.0));
        let menu_size = size(px(228.0), px(150.0));

        // Normal cursor inside viewport stays untouched.
        assert_eq!(
            clamp_menu_origin(point(px(120.0), px(140.0)), menu_size, viewport),
            point(px(120.0), px(140.0))
        );
        // Bottom-right corner clamps cleanly inside margins.
        assert_eq!(
            clamp_menu_origin(point(px(790.0), px(590.0)), menu_size, viewport),
            point(px(800.0 - 228.0 - 8.0), px(600.0 - 150.0 - 8.0))
        );
        // Negative coordinates clamp to margin.
        assert_eq!(
            clamp_menu_origin(point(px(-20.0), px(-10.0)), menu_size, viewport),
            point(px(8.0), px(8.0))
        );
    }

    #[test]
    fn keyboard_navigation_skips_disabled_and_separators() {
        let entries = sample_entries();
        assert_eq!(step_selected_index(&entries, None, 1), Some(0));
        assert_eq!(step_selected_index(&entries, Some(0), 1), Some(3));
        assert_eq!(step_selected_index(&entries, Some(3), 1), Some(0));
        assert_eq!(step_selected_index(&entries, Some(0), -1), Some(3));
    }

    #[gpui::test]
    async fn context_menu_clamps_dispatches_and_dismisses_on_esc(cx: &mut gpui::TestAppContext) {
        let fired = std::rc::Rc::new(std::cell::RefCell::new(Vec::<&'static str>::new()));
        let dismissed = std::rc::Rc::new(std::cell::Cell::new(false));
        let f1 = fired.clone();
        let d1 = dismissed.clone();

        let bounds = gpui::Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(500.0), px(360.0)),
        };
        let window = cx
            .update(|cx| {
                register_context_menu_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |window, cx| {
                        let entries = vec![
                            ContextMenuEntry::Action(
                                ContextMenuItem::new("copy", "Copy", {
                                    let f = f1.clone();
                                    move |_, _| f.borrow_mut().push("copy")
                                })
                                .with_shortcut("Ctrl+C"),
                            ),
                            ContextMenuEntry::Separator,
                            ContextMenuEntry::Action(
                                ContextMenuItem::new("paste", "Paste", |_, _| {})
                                    .with_shortcut("Ctrl+V"),
                            ),
                        ];
                        cx.new(|cx| {
                            StudioContextMenu::open(
                                StudioTheme::basalt_dark(),
                                point(px(490.0), px(350.0)),
                                entries,
                                None,
                                move |_, _| d1.set(true),
                                window,
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open context menu window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let menu = window.root(&mut vcx).expect("menu root");

        menu.read_with(&vcx, |m, _| {
            let origin = m.last_clamped_origin.expect("clamped origin recorded");
            let msize = m.last_menu_size.expect("menu size recorded");
            assert!(
                f32::from(origin.x) + f32::from(msize.width) <= 500.0 - 7.5,
                "menu overflowed right viewport edge: origin={origin:?} size={msize:?}"
            );
            assert!(
                f32::from(origin.y) + f32::from(msize.height) <= 360.0 - 7.5,
                "menu overflowed bottom viewport edge: origin={origin:?} size={msize:?}"
            );
        });

        // Pressing Esc dismisses cleanly.
        vcx.update(|window, cx| {
            menu.update(cx, |m, cx| m.on_dismiss_action(&MenuDismiss, window, cx));
        });
        assert!(dismissed.get(), "dismiss callback must fire on Esc");
        assert!(menu.read_with(&vcx, |m, _| m.is_dismissed()));

        // Activating Copy dispatches the action and dismisses.
        vcx.update(|window, cx| {
            menu.update(cx, |m, cx| {
                m.dismissed = false;
                assert!(m.trigger_by_id("copy", window, cx));
            });
        });
        assert_eq!(*fired.borrow(), vec!["copy"]);
    }
}
