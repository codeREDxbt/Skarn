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

use gpui::{AppContext, Context, Entity, Window};

use crate::runtime_bridge::RuntimeBridge;
use crate::ui::StudioTextInput;

mod host;
mod render;
#[cfg(test)]
mod tests;

use host::ChildWebViewHost;
pub use host::{format_console_context, validate_preview_url, BrowserViewport, ConsoleEntry};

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
