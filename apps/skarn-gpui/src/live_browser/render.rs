//! GPUI rendering for `LiveBrowserView` (toolbar, guardrail callout, preview surface).

use gpui::{div, prelude::*, px, Context, Render, SharedString, Window};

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
    icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioIcon, ICON_SM,
};

#[cfg(not(windows))]
use super::{
    validate_preview_url, LIVE_BROWSER_COPY_URL_LABEL, LIVE_BROWSER_EXTERNAL_EMPTY_DESC,
    LIVE_BROWSER_EXTERNAL_READY_DESC, LIVE_BROWSER_EXTERNAL_READY_TITLE,
    LIVE_BROWSER_EXTERNAL_TITLE, LIVE_BROWSER_OPEN_EXTERNAL_LABEL,
};
use super::{BrowserViewport, LiveBrowserView};
#[cfg(windows)]
use super::{LIVE_BROWSER_EMPTY_DESC, LIVE_BROWSER_EMPTY_TITLE};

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
        #[cfg(all(windows, not(test)))]
        let weak_slot = cx.entity().downgrade();

        #[cfg(all(windows, not(test)))]
        let slot_probe = gpui::canvas(
            move |bounds, _, cx| {
                let x = f32::from(bounds.origin.x);
                let y = f32::from(bounds.origin.y);
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                if w > 40.0 && h > 40.0 {
                    let _ = weak_slot.update(cx, |this, _| {
                        this.resize_host((x, y, w, h));
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full();

        #[cfg(all(windows, test))]
        let slot_probe = gpui::Empty;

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
                    let valid_target = (is_live && self.blocked_reason.is_none())
                        .then(|| validate_preview_url(&self.current_url).ok())
                        .flatten()
                        .map(|v| v.normalized);
                    let open_target = valid_target.clone();
                    let copy_target = valid_target.clone();
                    let has_valid = valid_target.is_some();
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
