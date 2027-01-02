//! Platform preview host, viewport geometry, URL guardrail, and console context formatting.

#[cfg(all(windows, not(test)))]
use std::sync::{Arc, Mutex};

#[cfg(all(windows, not(test)))]
use gpui::Window;
use url::Url;

use crate::ui::StudioIcon;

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
    #[cfg(any(windows, test))]
    pub const fn max_width_px(self) -> Option<f32> {
        match self {
            Self::Desktop => None,
            Self::Tablet => Some(768.0),
            Self::Mobile => Some(390.0),
        }
    }

    /// Compute the effective child preview rectangle inside a host slot.
    #[cfg(any(windows, test))]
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
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Live Browser URLs cannot include credentials.".to_string());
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
pub(super) struct ChildWebViewHost {
    webview: wry::WebView,
    pub(super) isolated_origin: String,
}

#[cfg(all(windows, not(test)))]
impl ChildWebViewHost {
    pub(super) fn create(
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

    pub(super) fn set_bounds(&self, bounds_xywh: (f32, f32, f32, f32)) {
        use wry::dpi::{LogicalPosition, LogicalSize};
        use wry::Rect;
        let _ = self.webview.set_bounds(Rect {
            position: LogicalPosition::new(bounds_xywh.0 as f64, bounds_xywh.1 as f64).into(),
            size: LogicalSize::new(bounds_xywh.2 as f64, bounds_xywh.3 as f64).into(),
        });
    }

    pub(super) fn navigate(&self, url: &str) {
        let _ = self.webview.load_url(url);
    }

    pub(super) fn reload(&self) {
        let _ = self.webview.reload();
    }

    pub(super) fn go_back(&self) {
        let _ = self.webview.evaluate_script("window.history.back();");
    }

    pub(super) fn go_forward(&self) {
        let _ = self.webview.evaluate_script("window.history.forward();");
    }
}

#[cfg(not(all(windows, not(test))))]
pub(super) struct ChildWebViewHost;
