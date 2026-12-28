//! Studio v3 Toast Notification Queue & Bottom-Right Hairline Stack.
//!
//! Features:
//! - Deduplication by `(tone, title, detail)` within the active queue
//! - Auto-dismiss timer with hover-pause support
//! - Explicit close button + selectable/copyable text (no accidental card-click dismiss)
//! - Max visible cap (4 cards), layered above `StudioModal` (`priority(50)`) and below
//!   `StudioContextMenu` (`priority(90)`)
//! - Matte floating surfaces, 1px `grid_major` hairlines, 2px left mineral stripe

use std::time::{Duration, Instant};

use gpui::{deferred, div, prelude::*, px, AnyElement, FontWeight, SharedString};

use crate::theme::{StudioTheme, RADIUS_SM, SPACE_2, SPACE_3, SPACE_HALF, TYPE_META, TYPE_UI};
use crate::ui::{icon, studio_tooltip, StudioButton, StudioIcon, ICON_MD};

pub const MAX_VISIBLE_TOASTS: usize = 4;
pub const DEFAULT_TOAST_DURATION: Duration = Duration::from_secs(5);
pub const ERROR_TOAST_DURATION: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToastTone {
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToastItem {
    pub id: u64,
    pub tone: ToastTone,
    pub title: String,
    pub detail: Option<String>,
    pub remaining: Duration,
    pub hovered: bool,
    pub last_tick: Instant,
}

/// Deterministic, headless-testable toast queue.
pub struct ToastQueue {
    next_id: u64,
    items: Vec<ToastItem>,
}

impl Default for ToastQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastQueue {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            items: Vec::new(),
        }
    }

    pub fn items(&self) -> &[ToastItem] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Push a toast; deduplicates identical active `(tone, title, detail)` entries by refreshing
    /// their remaining duration instead of stacking duplicates.
    pub fn push(
        &mut self,
        tone: ToastTone,
        title: impl Into<String>,
        detail: Option<String>,
        now: Instant,
    ) -> u64 {
        let title = title.into();
        let duration = match tone {
            ToastTone::Error => ERROR_TOAST_DURATION,
            _ => DEFAULT_TOAST_DURATION,
        };
        if let Some(existing) = self
            .items
            .iter_mut()
            .find(|item| item.tone == tone && item.title == title && item.detail == detail)
        {
            existing.remaining = duration;
            existing.last_tick = now;
            return existing.id;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(ToastItem {
            id,
            tone,
            title,
            detail,
            remaining: duration,
            hovered: false,
            last_tick: now,
        });
        while self.items.len() > MAX_VISIBLE_TOASTS {
            self.items.remove(0);
        }
        id
    }

    pub fn dismiss(&mut self, id: u64) {
        self.items.retain(|item| item.id != id);
    }

    pub fn all_hovered(&self) -> bool {
        !self.items.is_empty() && self.items.iter().all(|item| item.hovered)
    }

    pub fn set_hovered(&mut self, id: u64, hovered: bool, now: Instant) -> bool {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            if item.hovered == hovered {
                return false;
            }
            if !item.hovered && hovered {
                let elapsed = now.saturating_duration_since(item.last_tick);
                item.remaining = item.remaining.saturating_sub(elapsed);
            }
            item.hovered = hovered;
            item.last_tick = now;
            return true;
        }
        false
    }

    /// Advance non-hovered toast timers and remove expired entries. Returns `true` if any expired.
    pub fn tick(&mut self, now: Instant) -> bool {
        let before = self.items.len();
        self.items.retain_mut(|item| {
            let elapsed = now.saturating_duration_since(item.last_tick);
            item.last_tick = now;
            if item.hovered {
                return true;
            }
            item.remaining = item.remaining.saturating_sub(elapsed);
            !item.remaining.is_zero()
        });
        self.items.len() != before
    }
}

/// Render the non-intrusive bottom-right Studio v3 toast stack.
pub fn render_toast_stack(
    items: &[ToastItem],
    t: StudioTheme,
    on_dismiss: impl Fn(u64, &mut gpui::Window, &mut gpui::App) + Clone + 'static,
    on_hover: impl Fn(u64, bool, &mut gpui::Window, &mut gpui::App) + Clone + 'static,
) -> Option<AnyElement> {
    if items.is_empty() {
        return None;
    }

    let cards = items.iter().map(|item| {
        let (stripe, ic) = match item.tone {
            ToastTone::Info => (t.info, StudioIcon::Bell),
            ToastTone::Ok => (t.ok, StudioIcon::Check),
            ToastTone::Warn => (t.warn, StudioIcon::Warning),
            ToastTone::Error => (t.err, StudioIcon::Error),
        };
        let id = item.id;
        let dismiss_cb = on_dismiss.clone();
        let hover_cb = on_hover.clone();
        let title: SharedString = item.title.clone().into();
        let detail: Option<SharedString> = item.detail.clone().map(Into::into);

        div()
            .id(("studio-toast", id))
            .debug_selector(move || format!("studio-toast-card-{id}"))
            .relative()
            .w(px(320.0))
            .max_w_full()
            .rounded(px(RADIUS_SM))
            .bg(t.surface_floating)
            .border_1()
            .border_color(t.grid_major)
            .overflow_hidden()
            .pl(px(SPACE_3))
            .pr(px(SPACE_3))
            .py(px(SPACE_2))
            .flex()
            .items_start()
            .gap(px(SPACE_2))
            .on_hover(move |hovered, window, cx| {
                hover_cb(id, *hovered, window, cx);
            })
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.0))
                    .bg(stripe),
            )
            .child(
                div()
                    .h(px(17.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(icon(ic, ICON_MD, stripe)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_HALF))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(px(TYPE_UI))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child(title),
                    )
                    .when_some(detail, |col, text| {
                        col.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_secondary)
                                .child(text),
                        )
                    }),
            )
            .child(
                StudioButton::icon_only(
                    SharedString::from(format!("studio-toast-close-{id}")),
                    t,
                    StudioIcon::Close,
                    20.0,
                    t.ink_muted,
                    t.surface_hover,
                )
                .tooltip(studio_tooltip(t, "Dismiss notification"))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    dismiss_cb(id, window, cx);
                }),
            )
    });

    Some(
        deferred(
            div()
                .id("studio-toast-stack")
                .absolute()
                .right(px(14.0))
                .bottom(px(14.0))
                .max_w_full()
                .pl(px(14.0))
                .flex()
                .flex_col()
                .items_end()
                .gap(px(SPACE_2))
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .children(cards),
        )
        .priority(70)
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_queue_dedupes_caps_pauses_on_hover_and_expires() {
        let t0 = Instant::now();
        let mut q = ToastQueue::new();

        let id1 = q.push(ToastTone::Ok, "Turn complete", Some("Session A".into()), t0);
        let id1_dup = q.push(
            ToastTone::Ok,
            "Turn complete",
            Some("Session A".into()),
            t0 + Duration::from_secs(2),
        );
        assert_eq!(id1, id1_dup);
        assert_eq!(q.items().len(), 1);

        // Hover pause keeps toast alive past expiry
        q.set_hovered(id1, true, t0 + Duration::from_secs(3));
        assert!(!q.tick(t0 + Duration::from_secs(20)));
        assert_eq!(q.items().len(), 1);

        // Unhovering resumes countdown and expires
        q.set_hovered(id1, false, t0 + Duration::from_secs(20));
        assert!(q.tick(t0 + Duration::from_secs(26)));
        assert!(q.is_empty());

        // Cap enforcement (max 4 visible)
        for i in 0..6 {
            q.push(ToastTone::Info, format!("Notice {i}"), None, t0);
        }
        assert_eq!(q.items().len(), MAX_VISIBLE_TOASTS);
        assert_eq!(q.items()[0].title, "Notice 2");

        let target = q.items()[0].id;
        q.dismiss(target);
        assert_eq!(q.items().len(), MAX_VISIBLE_TOASTS - 1);
    }

    #[gpui::test]
    async fn toast_stack_clamps_cleanly_at_260px_and_320px(cx: &mut gpui::TestAppContext) {
        for width in [260.0_f32, 320.0_f32] {
            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(360.0)),
            };
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| cx.new(|_| ToastHarness),
                    )
                })
                .await
                .expect("open toast harness");

            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
            let card = vcx
                .debug_bounds("studio-toast-card-1")
                .expect("toast card bounds");
            assert!(
                f32::from(card.left()) >= -0.5 && f32::from(card.right()) <= width + 0.5,
                "toast@{width}: card overflowed viewport (card={card:?})"
            );
        }
    }

    struct ToastHarness;

    impl gpui::Render for ToastHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let items = vec![ToastItem {
                id: 1,
                tone: ToastTone::Error,
                title: "A very long notification title that should truncate safely".into(),
                detail: Some(
                    "Wrapped detail text verifying narrow viewport containment on Windows and Linux."
                        .into(),
                ),
                remaining: DEFAULT_TOAST_DURATION,
                hovered: false,
                last_tick: Instant::now(),
            }];
            div().relative().size_full().when_some(
                render_toast_stack(
                    &items,
                    StudioTheme::basalt_dark(),
                    |_, _, _| {},
                    |_, _, _, _| {},
                ),
                |el, stack| el.child(stack),
            )
        }
    }
}
