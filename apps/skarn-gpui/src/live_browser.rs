//! On-Demand Lazy Live Browser (`live_browser.rs`).
//!
//! Strict zero-idle-overhead invariant:
//! - On normal app boot (`AgentsWindow`, `EditorWindow`, or `Both`), **zero**
//!   WebView2 runtime, controller, or helper process is spawned.
//! - Only when the user explicitly toggles Live Browser open (on Windows, outside
//!   headless `cfg(test)`) does this pane attach a child `wry::WebView` over the
//!   parent GPUI `Window` handle (strictly zero `tauri` dependency).
//! - Closing Live Browser drops the `Option<ChildWebViewHost>` immediately,
//!   tearing down the WebView2 instance cleanly.
//! - Localhost-only URL guardrail enforces per-port loopback isolation and
//!   blocks remote hosts / unsafe schemes with a Studio v3 `StudioCallout`.

use std::sync::{Arc, Mutex};

use gpui::{canvas, div, prelude::*, px, Context, Entity, Render, SharedString, Window};
use url::Url;

use crate::runtime_bridge::RuntimeBridge;
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_2, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3,
    SPACE_HALF, TYPE_BADGE, TYPE_META,
};
#[cfg(not(windows))]
use crate::theme::{RADIUS_MD, SPACE_5, SPACE_6, TYPE_BODY, TYPE_UI};
#[cfg(windows)]
use crate::ui::StudioEmptyState;
#[cfg(not(windows))]
use crate::ui::ICON_LG;
use crate::ui::{
    icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioIcon, StudioTextInput,
    ICON_SM,
};

pub const DEFAULT_PREVIEW_URL: &str = "http://localhost:5173";
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const LIVE_BROWSER_EMPTY_TITLE: &str = "Enter a local URL or start a dev server";
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const LIVE_BROWSER_EMPTY_DESC: &str = "Preview stays on localhost and 127.0.0.1 only.";
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const LIVE_BROWSER_EXTERNAL_TITLE: &str = "Open preview in your browser";
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const LIVE_BROWSER_EXTERNAL_READY_TITLE: &str = "Local preview ready";
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const LIVE_BROWSER_EXTERNAL_EMPTY_DESC: &str =
    "Enter a localhost or 127.0.0.1 URL to open it in your default browser.";
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const LIVE_BROWSER_EXTERNAL_READY_DESC: &str =
    "Skarn opens local previews in your default browser on this system. Previews stay restricted to localhost and 127.0.0.1.";
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const LIVE_BROWSER_OPEN_EXTERNAL_LABEL: &str = "Open in default browser";
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const LIVE_BROWSER_COPY_URL_LABEL: &str = "Copy URL";

/// Viewport width preset for responsive testing inside Live Browser.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BrowserViewport {
    #[default]
    Desktop,
    Tablet,
    Mobile,
}

impl BrowserViewport {
    pub const ALL: [Self; 3] = [Self::Desktop, Self::Tablet, Self::Mobile];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Tablet => "Tablet",
            Self::Mobile => "Mobile",
        }
    }

    pub const fn icon(self) -> StudioIcon {
        match self {
            Self::Desktop => StudioIcon::Monitor,
            Self::Tablet => StudioIcon::Tablet,
            Self::Mobile => StudioIcon::Mobile,
        }
    }

    /// Constrained preview width in logical pixels (`None` fills available container).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub const fn max_width_px(self) -> Option<f32> {
        match self {
            Self::Desktop => None,
            Self::Tablet => Some(768.0),
            Self::Mobile => Some(390.0),
        }
    }

    /// Compute the effective child preview rectangle inside a host slot.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn compute_rect(self, slot_w: f32, slot_h: f32) -> (f32, f32, f32, f32) {
        let clamped_h = slot_h.max(60.0);
        match self.max_width_px() {
            None => (0.0, 0.0, slot_w.max(120.0), clamped_h),
            Some(target_w) => {
                let eff_w = target_w.min(slot_w.max(120.0));
                let offset_x = ((slot_w - eff_w) * 0.5).max(0.0);
                (offset_x, 0.0, eff_w, clamped_h)
            }
        }
    }
}

/// Structured console diagnostic captured from the preview page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsoleEntry {
    pub level: String,
    pub message: String,
}

/// Format captured console errors/warnings as structured markdown context for the agent composer.
pub fn format_console_context(url: &str, entries: &[ConsoleEntry]) -> String {
    let mut out = format!("### Live Browser Console Context ({url})\n");
    if entries.is_empty() {
        out.push_str("- No console errors or warnings captured.\n");
        return out;
    }
    for entry in entries.iter().take(40) {
        out.push_str(&format!("- **[{}]** {}\n", entry.level, entry.message));
    }
    out
}

/// Validated localhost preview target with explicit loopback origin & port.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedPreviewUrl {
    pub normalized: String,
    pub origin: String,
    pub port: u16,
}

/// Enforce Skarn's strict localhost-only preview guardrail and per-port isolation.
/// Allows only `http://` or `https://` URLs targeting `localhost`, `127.0.0.1`, or `[::1]`.
pub fn validate_preview_url(raw: &str) -> Result<ValidatedPreviewUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a local server URL (e.g. http://localhost:5173).".to_string());
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme).map_err(|e| format!("Invalid URL: {e}"))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(format!(
            "Blocked scheme `{scheme}:`. Live Browser allows only http:// or https:// on localhost."
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL must include a localhost host.".to_string())?;
    let lower_host = host.to_ascii_lowercase();
    let is_loopback = matches!(
        lower_host.as_str(),
        "localhost" | "127.0.0.1" | "::1" | "[::1]"
    );
    if !is_loopback {
        return Err(format!(
            "Blocked remote host `{host}`. Live Browser enforces strict localhost/127.0.0.1 isolation."
        ));
    }
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "Could not determine preview port.".to_string())?;
    let origin = format!("{scheme}://{host}:{port}");
    Ok(ValidatedPreviewUrl {
        normalized: parsed.to_string(),
        origin,
        port,
    })
}

/// Console hook script injected into the child WebView2 instance to forward
/// runtime errors/warnings back into Rust via IPC.
#[cfg(all(windows, not(test)))]
const CONSOLE_CAPTURE_JS: &str = r#"
(() => {
  if (window.__skarnConsoleHookInstalled) return;
  window.__skarnConsoleHookInstalled = true;
  const send = (level, args) => {
    try {
      const msg = Array.from(args).map(a => {
        if (typeof a === 'string') return a;
        try { return JSON.stringify(a); } catch { return String(a); }
      }).join(' ');
      window.ipc.postMessage(JSON.stringify({ level, message: msg.slice(0, 1000) }));
    } catch {}
  };
  const origErr = console.error.bind(console);
  console.error = (...args) => { send('error', args); origErr(...args); };
  const origWarn = console.warn.bind(console);
  console.warn = (...args) => { send('warn', args); origWarn(...args); };
  window.addEventListener('error', (e) => {
    send('error', [e.message || 'Unhandled error']);
  });
  window.addEventListener('unhandledrejection', (e) => {
    send('error', ['Unhandled rejection:', String(e.reason)]);
  });
})();
"#;

/// Lazy platform WebView2 host (`None` on boot, created ONLY on user toggle).
#[cfg(all(windows, not(test)))]
struct ChildWebViewHost {
    webview: wry::WebView,
    isolated_origin: String,
}

#[cfg(all(windows, not(test)))]
impl ChildWebViewHost {
    fn create(
        window: &Window,
        url: &ValidatedPreviewUrl,
        bounds_xywh: (f32, f32, f32, f32),
        console_sink: Arc<Mutex<Vec<ConsoleEntry>>>,
    ) -> Result<Self, String> {
        use wry::dpi::{LogicalPosition, LogicalSize};
        use wry::{Rect, WebViewBuilder};

        let allowed_origin = url.origin.clone();
        let rect = Rect {
            position: LogicalPosition::new(bounds_xywh.0 as f64, bounds_xywh.1 as f64).into(),
            size: LogicalSize::new(bounds_xywh.2 as f64, bounds_xywh.3 as f64).into(),
        };

        let webview = WebViewBuilder::new()
            .with_url(&url.normalized)
            .with_bounds(rect)
            .with_devtools(true)
            .with_initialization_script(CONSOLE_CAPTURE_JS)
            .with_navigation_handler(move |target| {
                validate_preview_url(&target).is_ok_and(|v| v.origin == allowed_origin)
            })
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_ipc_handler(move |req| {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(req.body()) {
                    let level = parsed
                        .get("level")
                        .and_then(|v| v.as_str())
                        .unwrap_or("info")
                        .to_string();
                    let message = parsed
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !message.is_empty() {
                        if let Ok(mut buf) = console_sink.lock() {
                            buf.push(ConsoleEntry { level, message });
                            if buf.len() > 200 {
                                let drain = buf.len() - 200;
                                buf.drain(0..drain);
                            }
                        }
                    }
                }
            })
            .build_as_child(window)
            .map_err(|e| format!("WebView2 init failed: {e}"))?;

        Ok(Self {
            webview,
            isolated_origin: url.origin.clone(),
        })
    }

    fn set_bounds(&self, bounds_xywh: (f32, f32, f32, f32)) {
        use wry::dpi::{LogicalPosition, LogicalSize};
        use wry::Rect;
        let _ = self.webview.set_bounds(Rect {
            position: LogicalPosition::new(bounds_xywh.0 as f64, bounds_xywh.1 as f64).into(),
            size: LogicalSize::new(bounds_xywh.2 as f64, bounds_xywh.3 as f64).into(),
        });
    }

    fn navigate(&self, url: &str) {
        let _ = self.webview.load_url(url);
    }

    fn reload(&self) {
        let _ = self.webview.reload();
    }

    fn go_back(&self) {
        let _ = self.webview.evaluate_script("window.history.back();");
    }

    fn go_forward(&self) {
        let _ = self.webview.evaluate_script("window.history.forward();");
    }
}

#[cfg(not(all(windows, not(test))))]
struct ChildWebViewHost;

pub struct LiveBrowserView {
    bridge: Entity<RuntimeBridge>,
    url_input: Entity<StudioTextInput>,
    current_url: String,
    has_navigated: bool,
    active_origin: Option<String>,
    active_port: Option<u16>,
    viewport: BrowserViewport,
    blocked_reason: Option<String>,
    console_entries: Arc<Mutex<Vec<ConsoleEntry>>>,
    host: Option<ChildWebViewHost>,
    last_slot_bounds: Option<(f32, f32, f32, f32)>,
    #[cfg_attr(not(all(windows, not(test))), allow(dead_code))]
    last_host_rect: Option<(f32, f32, f32, f32)>,
    focus_handle: gpui::FocusHandle,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl LiveBrowserView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let t = bridge.read(cx).theme();
        let weak_submit = cx.entity().downgrade();
        let url_input = cx.new(|cx| {
            StudioTextInput::new("live-browser-url-input", DEFAULT_PREVIEW_URL, t, cx)
                .with_compact(true)
                .with_monospace(true)
                .on_submit(move |val, window, cx| {
                    let next = val.to_string();
                    let _ = weak_submit.update(cx, |view, cx| {
                        view.navigate_to(next, window, cx);
                    });
                })
        });

        let (initial_key, initial_theme_variant) =
            bridge.read_with(cx, |b, _| (b.live_browser_observer_key(), b.theme_variant));
        cx.observe(&bridge, |this, b, cx| {
            let (key, t, open) = b.read_with(cx, |br, _| {
                (
                    br.live_browser_observer_key(),
                    br.theme(),
                    br.live_browser_open,
                )
            });
            // Strict lazy teardown: drop the child WebView2 controller immediately when closed.
            if !open && this.host.is_some() {
                this.teardown_host();
            }
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.url_input.update(cx, |inp, cx| inp.set_theme(t, cx));
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            url_input,
            current_url: String::new(),
            has_navigated: false,
            active_origin: None,
            active_port: None,
            viewport: BrowserViewport::Desktop,
            blocked_reason: None,
            console_entries: Arc::new(Mutex::new(Vec::new())),
            // Invariant: NEVER instantiate WebView2 on startup or auto-navigate cold.
            host: None,
            last_slot_bounds: None,
            last_host_rect: None,
            focus_handle: cx.focus_handle(),
            last_observer_key: initial_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    /// Returns whether a live child WebView2 controller is currently allocated.
    pub fn has_live_host(&self) -> bool {
        self.host.is_some()
    }

    pub fn teardown_host(&mut self) {
        self.host = None;
        self.has_navigated = false;
        self.active_origin = None;
        self.active_port = None;
    }

    #[cfg(test)]
    pub fn viewport(&self) -> BrowserViewport {
        self.viewport
    }

    #[cfg(test)]
    pub fn blocked_reason(&self) -> Option<&str> {
        self.blocked_reason.as_deref()
    }

    pub fn set_viewport(&mut self, viewport: BrowserViewport, cx: &mut Context<Self>) {
        self.viewport = viewport;
        #[cfg(all(windows, not(test)))]
        if let (Some(host), Some((sx, sy, sw, sh))) = (&self.host, self.last_slot_bounds) {
            let (ox, oy, w, h) = self.viewport.compute_rect(sw, sh);
            host.set_bounds((sx + ox, sy + oy, w, h));
        }
        cx.notify();
    }

    pub fn navigate_to(&mut self, raw_url: String, window: &mut Window, cx: &mut Context<Self>) {
        match validate_preview_url(&raw_url) {
            Ok(validated) => {
                self.blocked_reason = None;
                self.current_url = validated.normalized.clone();
                self.has_navigated = true;
                self.active_origin = Some(validated.origin.clone());
                self.active_port = Some(validated.port);
                self.url_input.update(cx, |inp, cx| {
                    inp.set_value(validated.normalized.clone(), cx)
                });
                if let Ok(mut buf) = self.console_entries.lock() {
                    buf.clear();
                }

                #[cfg(all(windows, not(test)))]
                {
                    let slot = self.last_slot_bounds.unwrap_or((0.0, 80.0, 800.0, 600.0));
                    let (ox, oy, w, h) = self.viewport.compute_rect(slot.2, slot.3);
                    let rect = (slot.0 + ox, slot.1 + oy, w, h);

                    // Enforce per-port isolation: recreate host if target origin/port changed.
                    let needs_recreate = self
                        .host
                        .as_ref()
                        .is_none_or(|h| h.isolated_origin != validated.origin);
                    if needs_recreate {
                        self.host = None;
                        match ChildWebViewHost::create(
                            window,
                            &validated,
                            rect,
                            Arc::clone(&self.console_entries),
                        ) {
                            Ok(h) => self.host = Some(h),
                            Err(err) => self.blocked_reason = Some(err),
                        }
                    } else if let Some(host) = &self.host {
                        host.navigate(&validated.normalized);
                        host.set_bounds(rect);
                    }
                }
                #[cfg(not(all(windows, not(test))))]
                let _ = window;
            }
            Err(reason) => {
                self.blocked_reason = Some(reason);
                self.has_navigated = false;
                // Drop live host if user attempted navigating outside localhost guardrail.
                self.host = None;
            }
        }
        cx.notify();
    }

    pub fn send_console_to_agent(&mut self, cx: &mut Context<Self>) {
        let entries = self
            .console_entries
            .lock()
            .map(|b| b.clone())
            .unwrap_or_default();
        let ctx_block = format_console_context(&self.current_url, &entries);
        self.bridge
            .update(cx, |b, cx| b.queue_composer_context(ctx_block, cx));
    }

    fn ensure_host_for_slot(
        &mut self,
        slot: (f32, f32, f32, f32),
        #[allow(unused_variables)] window: &mut Window,
    ) {
        self.last_slot_bounds = Some(slot);
        #[cfg(all(windows, not(test)))]
        {
            if self.blocked_reason.is_some() || !self.has_navigated || self.current_url.is_empty() {
                return;
            }
            let (ox, oy, w, h) = self.viewport.compute_rect(slot.2, slot.3);
            let rect = (slot.0 + ox, slot.1 + oy, w, h);
            if let Some(host) = &self.host {
                let changed = self.last_host_rect.is_none_or(|prev| {
                    (rect.0 - prev.0).abs() >= 1.5
                        || (rect.1 - prev.1).abs() >= 1.5
                        || (rect.2 - prev.2).abs() >= 1.5
                        || (rect.3 - prev.3).abs() >= 1.5
                });
                if changed {
                    host.set_bounds(rect);
                    self.last_host_rect = Some(rect);
                }
                return;
            }
            if let Ok(validated) = validate_preview_url(&self.current_url) {
                self.active_origin = Some(validated.origin.clone());
                self.active_port = Some(validated.port);
                if let Ok(h) = ChildWebViewHost::create(
                    window,
                    &validated,
                    rect,
                    Arc::clone(&self.console_entries),
                ) {
                    self.last_host_rect = Some(rect);
                    self.host = Some(h);
                }
            }
        }
    }
}

impl Render for LiveBrowserView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t: StudioTheme = self.bridge.read(cx).theme();
        let console_count = self.console_entries.lock().map(|b| b.len()).unwrap_or(0);
        let is_live = self.active_port.is_some();
        let has_console = console_count > 0;
        let port_label = self
            .active_port
            .map(|p| format!(":{p}"))
            .unwrap_or_else(|| "inactive".to_string());
        let weak_slot = cx.entity().downgrade();

        let slot_probe = canvas(
            move |bounds, window, cx| {
                let x = f32::from(bounds.origin.x);
                let y = f32::from(bounds.origin.y);
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                if w > 40.0 && h > 40.0 {
                    let _ = weak_slot.update(cx, |this, _| {
                        this.ensure_host_for_slot((x, y, w, h), window);
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full();

        div()
            .id("live-browser-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                    cx.stop_propagation();
                    this.bridge
                        .update(cx, |b, cx| b.set_live_browser_open(false, cx));
                }
            }))
            .size_full()
            .bg(t.well)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Browser toolbar
            .child(
                div()
                    .h(px(38.0))
                    .w_full()
                    .flex_shrink_0()
                    .bg(t.surface)
                    .border_b_1()
                    .border_color(t.grid_major)
                    .px(px(SPACE_2))
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        StudioButton::icon_only(
                            "browser-back-btn",
                            t,
                            StudioIcon::ArrowLeft,
                            24.0,
                            if is_live {
                                t.ink_secondary
                            } else {
                                t.ink_disabled
                            },
                            if is_live {
                                t.surface_hover
                            } else {
                                t.surface.alpha(0.0)
                            },
                        )
                        .tooltip(crate::ui::studio_tooltip(
                            t,
                            if is_live {
                                "Back"
                            } else {
                                "Back (load a localhost URL first)"
                            },
                        ))
                        .when(!is_live, |b| b.cursor_default())
                        .when(is_live, |b| {
                            b.on_click(cx.listener(|this, _, _, _| {
                                #[cfg(all(windows, not(test)))]
                                if let Some(h) = &this.host {
                                    h.go_back();
                                }
                                let _ = this;
                            }))
                        }),
                    )
                    .child(
                        StudioButton::icon_only(
                            "browser-forward-btn",
                            t,
                            StudioIcon::ArrowRight,
                            24.0,
                            if is_live {
                                t.ink_secondary
                            } else {
                                t.ink_disabled
                            },
                            if is_live {
                                t.surface_hover
                            } else {
                                t.surface.alpha(0.0)
                            },
                        )
                        .tooltip(crate::ui::studio_tooltip(
                            t,
                            if is_live {
                                "Forward"
                            } else {
                                "Forward (load a localhost URL first)"
                            },
                        ))
                        .when(!is_live, |b| b.cursor_default())
                        .when(is_live, |b| {
                            b.on_click(cx.listener(|this, _, _, _| {
                                #[cfg(all(windows, not(test)))]
                                if let Some(h) = &this.host {
                                    h.go_forward();
                                }
                                let _ = this;
                            }))
                        }),
                    )
                    .child(
                        StudioButton::icon_only(
                            "browser-reload-btn",
                            t,
                            StudioIcon::Refresh,
                            24.0,
                            if is_live {
                                t.ink_secondary
                            } else {
                                t.ink_disabled
                            },
                            if is_live {
                                t.surface_hover
                            } else {
                                t.surface.alpha(0.0)
                            },
                        )
                        .tooltip(crate::ui::studio_tooltip(
                            t,
                            if is_live {
                                "Reload page"
                            } else {
                                "Reload (load a localhost URL first)"
                            },
                        ))
                        .when(!is_live, |b| b.cursor_default())
                        .when(is_live, |b| {
                            b.on_click(cx.listener(|this, _, _, _| {
                                #[cfg(all(windows, not(test)))]
                                if let Some(h) = &this.host {
                                    h.reload();
                                }
                                let _ = this;
                            }))
                        }),
                    )
                    // URL bar
                    .child(div().flex_1().min_w_0().child(self.url_input.clone()))
                    // Per-port isolation pill (neutral until a localhost port is active)
                    .child(
                        div()
                            .id("browser-status-pill")
                            .px(px(SPACE_1))
                            .py(px(SPACE_HALF))
                            .rounded(px(RADIUS_1))
                            .bg(if is_live { t.ok_well } else { t.elevated })
                            .border_1()
                            .border_color(t.grid_minor)
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(if is_live { t.ok } else { t.ink_muted })
                            .flex_shrink_0()
                            .child(port_label),
                    )
                    // Viewport presets (Desktop / Tablet 768px / Mobile 390px)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_HALF))
                            .p(px(SPACE_HALF))
                            .rounded(px(RADIUS_SM))
                            .bg(t.elevated)
                            .border_1()
                            .border_color(t.grid_minor)
                            .flex_shrink_0()
                            .children(BrowserViewport::ALL.into_iter().map(|vp| {
                                let active = self.viewport == vp;
                                div()
                                    .id(SharedString::from(format!("browser-vp-{}", vp.label())))
                                    .w(px(24.0))
                                    .h(px(22.0))
                                    .rounded(px(RADIUS_2))
                                    .bg(if active { t.surface_active } else { t.elevated })
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(crate::ui::studio_tooltip(t, vp.label()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_viewport(vp, cx);
                                    }))
                                    .child(icon(
                                        vp.icon(),
                                        ICON_SM,
                                        if active { t.pyrite } else { t.ink_muted },
                                    ))
                            })),
                    )
                    // Console Capture -> Send to Agent
                    .child(
                        StudioButton::new(
                            "browser-send-console-btn",
                            if has_console {
                                format!("Console ({console_count}) → Agent")
                            } else {
                                "Console → Agent".to_string()
                            },
                            t,
                            ButtonVariant::Hairline,
                            Some(StudioIcon::Spark),
                            !is_live && !has_console,
                        )
                        .h(px(24.0))
                        .px(px(SPACE_2))
                        .text_size(px(TYPE_META))
                        .when(is_live || has_console, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.send_console_to_agent(cx);
                            }))
                        }),
                    )
                    // Close Live Browser (tears down WebView2 cleanly)
                    .child(
                        StudioButton::icon_only(
                            "browser-close-btn",
                            t,
                            StudioIcon::Close,
                            24.0,
                            t.ink_secondary,
                            t.err_well,
                        )
                        .tooltip(crate::ui::studio_tooltip(t, "Close Live Browser (Esc)"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.teardown_host();
                            this.bridge
                                .update(cx, |b, cx| b.set_live_browser_open(false, cx));
                        })),
                    ),
            )
            // Blocked guardrail callout (when non-localhost URL attempted)
            .when_some(self.blocked_reason.clone(), |col, reason| {
                col.child(
                    div()
                        .p(px(SPACE_3))
                        .flex_shrink_0()
                        .child(StudioCallout::render(
                            t,
                            CalloutTone::Warn,
                            "Localhost preview guardrail",
                            Some(reason.into()),
                            None,
                        )),
                )
            })
            // Preview hosting surface (embedded on Windows, calm external browser card elsewhere)
            .child({
                #[cfg(windows)]
                {
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .bg(t.well)
                        .overflow_hidden()
                        .child(slot_probe)
                        .child(StudioEmptyState::render(
                            t,
                            StudioIcon::Globe,
                            if self.host.is_some() {
                                "Live Browser active"
                            } else {
                                LIVE_BROWSER_EMPTY_TITLE
                            },
                            LIVE_BROWSER_EMPTY_DESC,
                            None,
                        ))
                }
                #[cfg(not(windows))]
                {
                    let valid_target = (self.has_navigated && self.blocked_reason.is_none())
                        .then(|| validate_preview_url(&self.current_url).ok())
                        .flatten()
                        .map(|v| v.normalized);
                    let open_target = valid_target.clone();
                    let copy_target = valid_target.clone();
                    let has_valid = valid_target.is_some();
                    let _ = slot_probe;
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .bg(t.well)
                        .p(px(SPACE_6))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(460.0))
                                .p(px(SPACE_5))
                                .rounded(px(RADIUS_MD))
                                .bg(t.surface)
                                .border_1()
                                .border_color(t.grid_major)
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(SPACE_3))
                                .child(
                                    div()
                                        .w(px(36.0))
                                        .h(px(36.0))
                                        .rounded(px(RADIUS_SM))
                                        .bg(t.well)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(StudioIcon::Globe, ICON_LG, t.ink_secondary)),
                                )
                                .child(
                                    div()
                                        .text_size(px(TYPE_BODY))
                                        .text_color(t.ink_bright)
                                        .child(if has_valid {
                                            LIVE_BROWSER_EXTERNAL_READY_TITLE
                                        } else {
                                            LIVE_BROWSER_EXTERNAL_TITLE
                                        }),
                                )
                                .when_some(valid_target, |card, url| {
                                    card.child(
                                        div()
                                            .max_w_full()
                                            .px(px(SPACE_3))
                                            .py(px(SPACE_1))
                                            .rounded(px(RADIUS_SM))
                                            .bg(t.well)
                                            .border_1()
                                            .border_color(t.grid_minor)
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .text_color(t.pyrite)
                                            .truncate()
                                            .child(url),
                                    )
                                })
                                .child(
                                    div()
                                        .text_size(px(TYPE_UI))
                                        .text_color(t.ink_secondary)
                                        .text_center()
                                        .child(if has_valid {
                                            LIVE_BROWSER_EXTERNAL_READY_DESC
                                        } else {
                                            LIVE_BROWSER_EXTERNAL_EMPTY_DESC
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(SPACE_2))
                                        .pt(px(SPACE_1))
                                        .child(
                                            StudioButton::new(
                                                "browser-open-external-btn",
                                                LIVE_BROWSER_OPEN_EXTERNAL_LABEL,
                                                t,
                                                ButtonVariant::Accent,
                                                Some(StudioIcon::Globe),
                                                !has_valid,
                                            )
                                            .h(px(28.0))
                                            .px(px(SPACE_3))
                                            .text_size(px(TYPE_UI))
                                            .when(has_valid, |btn| {
                                                btn.on_click(move |_, _, _| {
                                                    if let Some(url) = open_target.as_deref() {
                                                        crate::ui::context_menu::open_url_externally(url);
                                                    }
                                                })
                                            }),
                                        )
                                        .child(
                                            StudioButton::new(
                                                "browser-copy-url-btn",
                                                LIVE_BROWSER_COPY_URL_LABEL,
                                                t,
                                                ButtonVariant::Hairline,
                                                Some(StudioIcon::Copy),
                                                !has_valid,
                                            )
                                            .h(px(28.0))
                                            .px(px(SPACE_3))
                                            .text_size(px(TYPE_UI))
                                            .when(has_valid, |btn| {
                                                btn.on_click(move |_, _, cx| {
                                                    if let Some(url) = copy_target.as_deref() {
                                                        cx.write_to_clipboard(
                                                            gpui::ClipboardItem::new_string(
                                                                url.to_string(),
                                                            ),
                                                        );
                                                    }
                                                })
                                            }),
                                        ),
                                ),
                        )
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_url_guardrail_allows_loopback_and_blocks_remote_or_unsafe() {
        let ok_lh = validate_preview_url("http://localhost:5173/app").expect("localhost ok");
        assert_eq!(ok_lh.port, 5173);
        assert_eq!(ok_lh.origin, "http://localhost:5173");

        let ok_ip = validate_preview_url("http://127.0.0.1:3000").expect("127.0.0.1 ok");
        assert_eq!(ok_ip.port, 3000);
        assert_eq!(ok_ip.origin, "http://127.0.0.1:3000");

        let ok_v6 = validate_preview_url("http://[::1]:8080").expect("::1 ok");
        assert_eq!(ok_v6.port, 8080);

        assert!(validate_preview_url("https://example.com").is_err());
        assert!(validate_preview_url("http://evil.localhost.example.com:5173").is_err());
        assert!(validate_preview_url("file:///C:/Windows/win.ini").is_err());
        assert!(validate_preview_url("javascript:alert(1)").is_err());
        assert!(validate_preview_url("   ").is_err());
    }

    #[test]
    fn viewport_presets_enforce_tablet_and_mobile_geometry() {
        assert_eq!(BrowserViewport::Desktop.max_width_px(), None);
        assert_eq!(BrowserViewport::Tablet.max_width_px(), Some(768.0));
        assert_eq!(BrowserViewport::Mobile.max_width_px(), Some(390.0));

        let (x, y, w, h) = BrowserViewport::Tablet.compute_rect(1000.0, 600.0);
        assert_eq!((x, y, w, h), (116.0, 0.0, 768.0, 600.0));

        let (mx, my, mw, mh) = BrowserViewport::Mobile.compute_rect(1000.0, 600.0);
        assert_eq!((mx, my, mw, mh), (305.0, 0.0, 390.0, 600.0));
    }

    #[test]
    fn formats_console_context_for_agent_composer() {
        let formatted = format_console_context(
            "http://localhost:5173",
            &[ConsoleEntry {
                level: "error".into(),
                message: "TypeError: undefined is not a function".into(),
            }],
        );
        assert!(formatted.contains("http://localhost:5173"));
        assert!(formatted.contains("**[error]** TypeError: undefined is not a function"));
    }

    #[gpui::test]
    async fn live_browser_enforces_guardrail_and_lazy_lifecycle_headlessly(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| LiveBrowserView::new(bridge, cx))
                })
            })
            .await
            .expect("open live browser test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut vcx).expect("live browser root");

        // Lazy invariant: zero WebView2 controller created and no cold auto-navigation.
        assert!(!view.read_with(&vcx, |v, _| v.has_live_host()));
        assert!(!view.read_with(&vcx, |v, _| v.has_navigated));
        assert!(view.read_with(&vcx, |v, _| v.current_url.is_empty()));
        assert_eq!(
            view.read_with(&vcx, |v, _| v.viewport()),
            BrowserViewport::Desktop
        );

        // Switch viewport presets.
        view.update(&mut vcx, |v, cx| {
            v.set_viewport(BrowserViewport::Tablet, cx);
        });
        assert_eq!(
            view.read_with(&vcx, |v, _| v.viewport()),
            BrowserViewport::Tablet
        );

        // Remote host is blocked by localhost guardrail.
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.navigate_to("https://example.com".to_string(), window, cx);
            });
        });
        assert!(view.read_with(&vcx, |v, _| v.blocked_reason().is_some()));

        // Localhost clears the guardrail error.
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.navigate_to("http://127.0.0.1:4173".to_string(), window, cx);
            });
        });
        assert!(view.read_with(&vcx, |v, _| v.blocked_reason().is_none()));
    }

    #[test]
    fn live_browser_non_windows_fallback_validates_localhost_without_jargon() {
        let forbidden = ["webview2", "gpui", "not implemented", "wry"];
        for copy in [
            LIVE_BROWSER_EXTERNAL_TITLE,
            LIVE_BROWSER_EXTERNAL_READY_TITLE,
            LIVE_BROWSER_EXTERNAL_EMPTY_DESC,
            LIVE_BROWSER_EXTERNAL_READY_DESC,
            LIVE_BROWSER_OPEN_EXTERNAL_LABEL,
            LIVE_BROWSER_COPY_URL_LABEL,
        ] {
            let lower = copy.to_ascii_lowercase();
            for term in forbidden {
                assert!(
                    !lower.contains(term),
                    "fallback copy must not expose internal jargon {term:?}: {copy:?}"
                );
            }
        }
        assert!(validate_preview_url("http://localhost:5173").is_ok());
        assert!(validate_preview_url("http://127.0.0.1:8080/app").is_ok());
        assert!(validate_preview_url("http://[::1]:3000").is_ok());
        assert!(validate_preview_url("https://example.com").is_err());
        assert!(validate_preview_url("file:///etc/passwd").is_err());
        assert!(validate_preview_url("javascript:alert(1)").is_err());
    }

    #[test]
    fn live_browser_cold_state_disables_controls_and_avoids_green_isolated_pill() {
        let prod = include_str!("live_browser.rs")
            .split("mod tests {")
            .next()
            .unwrap_or("");
        assert!(
            !prod.contains(r#"unwrap_or_else(|| "isolated""#),
            "cold live_browser must not claim isolated active state before a host/port exists"
        );
        assert!(prod.contains("if is_live { t.ok_well } else { t.elevated }"));
        assert!(prod.contains("if is_live { t.ok } else { t.ink_muted }"));
        assert!(prod.contains("!is_live && !has_console"));
    }

    #[cfg(windows)]
    #[test]
    fn wry_dependency_is_linked_without_instantiating_webview() {
        // Keeps the lazy-init test guard strict (zero WebView2 runtime spawn)
        // while referencing the Windows-only wry crate in the test target.
        assert!(std::any::type_name::<wry::WebView>().contains("WebView"));
    }
}
